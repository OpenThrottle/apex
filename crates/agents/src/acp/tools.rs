//! An ACP tool call in the app's tool vocabulary, which is Claude Code's: what thread rules, the
//! permission card and an automation's allowed commands match on.
//!
//! ACP describes a call by its `kind` (`execute`, `edit`, `read`, `fetch`, …), a title and the
//! agent's own `rawInput`, whose fields no spec fixes. A call is mapped only when it is clear:
//! - `execute` with a string `command` (Antigravity: `CommandLine`) and nothing else that changes
//!   what runs becomes `Bash` with that `command`. Any other field (an `env`, say, which could do what a `VAR=…` prefix
//!   does) leaves it unmapped, so no shell rule or automation entry can answer it. A working
//!   directory field outside the run's folder is reported as the blocked path, which no rule
//!   answers either.
//! - `edit` and `read` naming one absolute path (one location, or a `file_path`/`filePath`/`path`
//!   field) become `Edit` and `Read` with a `file_path`; a path outside the run's folder is the
//!   blocked path.
//! - `fetch` with a `url` becomes `WebFetch`.
//!
//! Anything else keeps the agent's title (or kind) as its name and its `rawInput` as its input,
//! which the app only ever allows exactly.

use std::path::{Component, Path};

use serde_json::{Map, Value, json};

/// A tool call as the app sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct HostTool {
    /// `Bash`, `Edit`, `Read`, `WebFetch`, or the agent's own title or kind.
    pub name: String,
    pub input: Value,
    /// The agent's title for the call, for people.
    pub title: Option<String>,
    /// A path outside the run's folder that the call needs.
    pub blocked_path: Option<String>,
}

/// The `rawInput` fields that hold a shell call's command line, as each agent names it
/// (Antigravity's `run_command` says `CommandLine`).
const COMMAND_FIELDS: &[&str] = &["command", "CommandLine"];

/// The `rawInput` fields of a shell call that do not change what runs: labels, timeouts, and
/// Copilot's `commands`, the program names it read from the command line (the app matches the
/// command line itself, never that list). Antigravity sends `WaitMsBeforeAsync` and
/// `toolSummary`.
const HARMLESS_SHELL_FIELDS: &[&str] = &[
    "description",
    "timeout",
    "timeout_ms",
    "timeoutMs",
    "is_background",
    "isBackground",
    "commands",
    "WaitMsBeforeAsync",
    "toolSummary",
];

/// The `rawInput` fields that name the folder a shell call runs in.
const CWD_FIELDS: &[&str] = &[
    "cwd",
    "Cwd",
    "workdir",
    "workingDirectory",
    "working_directory",
    "dir",
    "directory",
];

/// The tool call `fields` (an ACP `ToolCall`, or the updates merged into one) in the app's
/// vocabulary, for a run in `cwd`.
#[must_use]
pub fn host_tool(fields: &Value, cwd: &Path) -> HostTool {
    let title = fields
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| !title.is_empty())
        .map(str::to_owned);
    let kind = fields
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("other");
    let raw = fields.get("rawInput").cloned().unwrap_or(Value::Null);
    let raw_fields = raw.as_object().cloned().unwrap_or_default();
    let mapped = match kind {
        "execute" => shell(&raw_fields, cwd),
        "edit" => file("Edit", fields, &raw_fields, cwd),
        "read" => file("Read", fields, &raw_fields, cwd),
        "fetch" => raw_fields
            .get("url")
            .and_then(Value::as_str)
            .map(|url| ("WebFetch".to_owned(), json!({ "url": url }), None)),
        _ => None,
    };
    let (name, input, blocked_path) = mapped.unwrap_or_else(|| {
        let name = title.clone().unwrap_or_else(|| kind.to_owned());
        let input = if raw.is_null() { json!({}) } else { raw };
        (name, input, None)
    });
    HostTool {
        name,
        input,
        title,
        blocked_path,
    }
}

type Mapped = Option<(String, Value, Option<String>)>;

fn shell(raw: &Map<String, Value>, cwd: &Path) -> Mapped {
    let mut commands = COMMAND_FIELDS.iter().filter_map(|key| raw.get(*key));
    let command = commands.next()?.as_str()?;
    if commands.next().is_some() {
        return None;
    }
    let mut blocked = None;
    for (key, value) in raw {
        if COMMAND_FIELDS.contains(&key.as_str()) || HARMLESS_SHELL_FIELDS.contains(&key.as_str()) {
            continue;
        }
        if CWD_FIELDS.contains(&key.as_str()) {
            let dir = value.as_str()?;
            if !inside(Path::new(dir), cwd) {
                blocked = Some(dir.to_owned());
            }
            continue;
        }
        return None;
    }
    let mut input = json!({ "command": command });
    if let Some(description) = raw.get("description").and_then(Value::as_str) {
        input["description"] = json!(description);
    }
    Some(("Bash".to_owned(), input, blocked))
}

fn file(name: &str, fields: &Value, raw: &Map<String, Value>, cwd: &Path) -> Mapped {
    let located: Vec<&str> = fields
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|location| location.get("path").and_then(Value::as_str))
        .collect();
    let named = ["file_path", "filePath", "path"]
        .iter()
        .find_map(|key| raw.get(*key).and_then(Value::as_str));
    let path = match (located.as_slice(), named) {
        ([one], None) => *one,
        ([one], Some(named)) if *one == named => named,
        ([], Some(named)) => named,
        _ => return None,
    };
    let path = if Path::new(path).is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path).display().to_string()
    };
    let blocked = (!inside(Path::new(&path), cwd)).then(|| path.clone());
    Some((name.to_owned(), json!({ "file_path": path }), blocked))
}

/// Whether `path` is `root` or under it, read lexically: a relative path is taken from `root`,
/// and any `..` counts as outside.
fn inside(path: &Path, root: &Path) -> bool {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    !path.components().any(|part| part == Component::ParentDir) && path.starts_with(root)
}
