//! What a tool call is about, read from its name and input without knowing which agent made it.
//!
//! Agents name their tools differently (`Bash`, `shell`, `exec_command`, `run_shell_command`;
//! `Write`, `apply_patch`, `write_file`), so a call is read by its shape: a shell tool's command,
//! or every path a file tool's input names. A tool not listed here is judged by the paths in its
//! input, as a read.

use serde_json::Value;

use crate::powershell;
use crate::shell::{self, Command};

/// A tool call reduced to what the rules judge.
pub(crate) struct Call {
    pub kind: Kind,
    /// The folder the call says it runs in (`workdir`, `cwd`), when it names one.
    pub cwd: Option<String>,
}

pub(crate) enum Kind {
    Shell(Vec<Command>),
    /// The paths a file tool names, as written; `write` when it changes them.
    Files {
        paths: Vec<String>,
        write: bool,
    },
}

const SHELL_TOOLS: &[&str] = &[
    "bash",
    "shell",
    "sh",
    "zsh",
    "exec",
    "exec_command",
    "execute",
    "execute_command",
    "local_shell",
    "run_shell_command",
    "run_terminal_cmd",
    "shell_command",
    "terminal",
    "command",
];

/// Shell tools that say they run PowerShell or `cmd`.
const WINDOWS_SHELL_TOOLS: &[&str] = &["powershell", "pwsh", "cmd"];

/// The simple commands of `line`, given to the shell tool `name`. On Windows most agents call their
/// tool `shell` and run PowerShell or `cmd` in it, some Git's bash: a line is then read both ways.
fn read_line(name: &str, line: &str) -> Vec<Command> {
    if WINDOWS_SHELL_TOOLS.contains(&name) {
        return powershell::parse(line);
    }
    let (mut commands, rest) = shell::read(line);
    if cfg!(windows) {
        // Neither of the two has heredocs: a body is text to all that can run the line.
        commands.extend(powershell::parse(&rest));
    }
    commands
}

const WRITE_TOOLS: &[&str] = &[
    "write",
    "edit",
    "multiedit",
    "notebookedit",
    "apply_patch",
    "patch",
    "write_file",
    "edit_file",
    "create_file",
    "replace",
    "str_replace",
    "str_replace_editor",
    "str_replace_based_edit_tool",
    "multi_edit",
];

/// Tools whose `pattern` is a path glob (not a regex, as grep's is).
const GLOB_TOOLS: &[&str] = &["glob", "find", "find_files", "list_files"];

/// Input keys that hold a path, or a list of paths.
const PATH_KEYS: &[&str] = &[
    "file_path",
    "filePath",
    "path",
    "paths",
    "notebook_path",
    "file",
    "files",
    "filename",
    "target_file",
    "absolute_path",
    "relative_path",
    "directory",
    "dir",
];

/// The tool's name as the lists above spell it: lower case, without an `mcp__server__` or
/// `functions.` prefix.
fn normalize(tool: &str) -> String {
    let name = tool.rsplit("__").next().unwrap_or(tool);
    let name = name.rsplit('.').next().unwrap_or(name);
    name.to_ascii_lowercase()
}

fn string_or_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// The command line of a shell tool: a string, or an argv where `["bash", "-lc", "…"]` means
/// its script.
fn command_line(input: &Value) -> Option<String> {
    let value = input.get("command").or_else(|| input.get("cmd"))?;
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let argv: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            let is_shell = argv.first().is_some_and(|program| {
                let name = program.rsplit('/').next().unwrap_or(program);
                matches!(name, "bash" | "sh" | "zsh" | "dash")
            });
            if is_shell
                && argv
                    .get(1)
                    .is_some_and(|flag| flag.starts_with('-') && flag.ends_with('c'))
            {
                argv.get(2).map(|script| (*script).to_owned())
            } else {
                if cfg!(windows)
                    && let Some(script) = windows_script(&argv)
                {
                    return Some(script);
                }
                // Each item is one word already: quote it so the parser keeps it whole.
                Some(
                    argv.iter()
                        .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            }
        }
        _ => None,
    }
}

/// The script of `["powershell.exe", "-Command", "…"]` or `["cmd", "/c", "…"]`.
fn windows_script(argv: &[&str]) -> Option<String> {
    let program = argv.first()?.rsplit(['/', '\\']).next()?;
    let program = program.to_ascii_lowercase();
    let flags: &[&str] = match program.trim_end_matches(".exe") {
        "powershell" | "pwsh" => &["-command", "-c"],
        "cmd" => &["/c", "/k"],
        "bash" | "sh" => &["-c", "-lc"],
        _ => return None,
    };
    let at = argv
        .iter()
        .position(|word| flags.contains(&word.to_ascii_lowercase().as_str()))?;
    Some(argv.get(at + 1..)?.join(" "))
}

/// The files an `apply_patch` body adds, changes, deletes or moves to.
fn patch_paths(patch: &str) -> Vec<String> {
    const MARKERS: &[&str] = &[
        "*** Add File: ",
        "*** Update File: ",
        "*** Delete File: ",
        "*** Move to: ",
    ];
    patch
        .lines()
        .filter_map(|line| {
            MARKERS
                .iter()
                .find_map(|marker| line.trim_start().strip_prefix(marker))
        })
        .map(|path| path.trim().to_owned())
        .collect()
}

pub(crate) fn read_call(tool: &str, input: &Value) -> Call {
    let name = normalize(tool);
    let cwd = ["workdir", "cwd", "working_directory"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
        .map(str::to_owned);
    if (SHELL_TOOLS.contains(&name.as_str()) || WINDOWS_SHELL_TOOLS.contains(&name.as_str()))
        && let Some(line) = command_line(input)
    {
        return Call {
            kind: Kind::Shell(read_line(&name, &line)),
            cwd,
        };
    }
    let mut paths: Vec<String> = PATH_KEYS
        .iter()
        .flat_map(|key| string_or_list(input.get(*key)))
        .collect();
    if let Some(edits) = input.get("edits").and_then(Value::as_array) {
        for edit in edits {
            paths.extend(
                PATH_KEYS
                    .iter()
                    .flat_map(|key| string_or_list(edit.get(*key))),
            );
        }
    }
    if name == "apply_patch" || name == "patch" {
        for key in ["input", "patch", "command"] {
            if let Some(body) = input.get(key).and_then(Value::as_str) {
                paths.extend(patch_paths(body));
            }
        }
        if let Some(body) = input.as_str() {
            paths.extend(patch_paths(body));
        }
    }
    if GLOB_TOOLS.contains(&name.as_str())
        && let Some(pattern) = input.get("pattern").and_then(Value::as_str)
    {
        let base = input.get("path").and_then(Value::as_str);
        paths.push(match base {
            Some(base)
                if !std::path::Path::new(pattern).is_absolute()
                    && !pattern.starts_with(['/', '~']) =>
            {
                format!("{}/{pattern}", base.trim_end_matches('/'))
            }
            _ => pattern.to_owned(),
        });
    }
    Call {
        kind: Kind::Files {
            paths,
            write: WRITE_TOOLS.contains(&name.as_str()),
        },
        cwd,
    }
}
