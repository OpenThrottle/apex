//! The Cursor driver (`cursor-agent --print --output-format stream-json`).
//!
//! cursor-agent assigns its own chat id (`system.init.session_id`), which a later turn resumes
//! with `--resume <id>`. v1 minted the id first with `cursor-agent create-chat`, a second process
//! before every new chat; apex takes the id the first turn reports instead ([`SessionIds::Assigned`],
//! as for Codex and agy), so no turn needs a mint. `--resume` with an id the CLI does not know
//! silently starts a fresh chat, which is why only an id the CLI reported is ever resumed.
//!
//! It has no system-prompt flag (the prompt gets a prefix) and no effort flag: a model id carries
//! its effort (`claude-opus-5-5-high`), so the model picker is the effort picker and the driver
//! lists no efforts. The working directory is `--workspace`, and `--trust` skips the
//! workspace-trust prompt a headless run cannot answer (it is not a permission boundary).
//!
//! | Access | argv | Measured on 2026.11.22 |
//! | --- | --- | --- |
//! | supervised | `--mode ask` | read-only: the model declines a write, no shell |
//! | auto-accept edits | (agent mode, no flag) | an edit is applied; a shell command is `rejected` unless the host's `~/.cursor/cli-config.json` allows it |
//! | full access | `--force` | every tool call runs unless the host denies it |
//!
//! `--` ends the options before the prompt, which may start with `---` (a skill's frontmatter).
//! See [`events`] for the stream model.
//!
//! ## MCP servers
//!
//! cursor-agent has no flag for an MCP config, but it loads a local plugin from `--plugin-dir`, and
//! a plugin's `.mcp.json` (`{"mcpServers": …}`) adds its servers. So a run's servers
//! ([`RunRequest::mcp`]) go into a plugin the driver writes to a directory of its own
//! ([`CursorDriver::mcp_root`], under the system temp dir), never the user's `~/.cursor` or the
//! repository's `.cursor`. The directory is named by a hash of what it holds, so runs with the same
//! servers share one and each run rewrites it (a temp-dir sweep loses nothing). Secrets are
//! `${env:VAR}` references the CLI fills in from its environment, so the files hold none.
//!
//! The plugin directory is named `ot`, and the CLI calls a plugin's server `plugin-<dir>-<server>`
//! (`plugin-ot-browser`), its tools `plugin-ot-browser-<tool>`. Plugin servers need no approval
//! (`--approve-mcps` is never passed: it would also approve the repository's `.cursor/mcp.json`). A
//! tool call is still a permission: `--force` runs it, while agent and `--mode ask` reject it unless
//! a `permissions.allow` rule `Mcp(<server>:<tool>)` matches. The CLI reads those rules from
//! `~/.cursor/cli-config.json` and from each `.cursor/cli.json` between the git root of its process
//! cwd and that cwd, never from `--workspace`. So outside full access the driver also writes a
//! `.cursor/cli.json` allowing the run's tools (`*` or each allowed one) and starts the CLI in that
//! directory, with the repository still the `--workspace`: AGENTS.md, rules and shell commands all
//! follow `--workspace`. The cost is that the repository's own `.cursor/cli.json` is not read for
//! such a run. Under `--force` every tool of a server runs, as under Claude's bypass mode; the
//! `enabledTools` a server entry takes was not enforced (2026.12.01), so it is not written.
//!
//! The CLI's own servers (`~/.cursor/mcp.json`, and the repository's `.cursor/mcp.json` once the
//! user has approved it) are not turned off: there is no strict mode, as with Codex and OpenCode.
//! A server the user has not approved or has disabled stays off. Measured on 2026.12.01: a stdio
//! server got its
//! `${env:VAR}` secret, `Mcp(plugin-ot-x:tool)` and `Mcp(plugin-ot-x:*)` let a call run in agent
//! and ask modes and an unlisted tool was rejected, and AGENTS.md was read with the process cwd
//! moved.
//!
//! ## Allowed commands
//!
//! An automation's allowed commands are not passed (`allowed_commands: false`, plan 01a2804e), though
//! the `.cursor/cli.json` above could carry them as `Shell(<words>)` allow rules. Measured on
//! 2026.12.04 with such a file in the process cwd (and `composer-2.5`):
//!
//! - `Shell(touch a)` matches as a word prefix: `touch a` and `touch a b` ran, `touch ab` was
//!   rejected. `Shell(touch c *)` allowed `touch c d`; `Shell(touch c:*)` matched nothing.
//! - Each part of a compound command is checked: `&&`, `;` and a line break joined to an unlisted
//!   `touch` were rejected, as were `$(…)` and `env VAR=… touch a`.
//! - In `--mode ask` an allowed command runs too (`Shell(uname)` ran `uname -a`), so the rules
//!   would reach supervised runs.
//!
//! Two holes rule it out. A variable assignment in front of an allowed command is ignored when
//! matching: under `Shell(git tag)`, `GIT_EDITOR="touch pwned" git tag -a v1` ran unasked and so
//! did `touch`, so any entry for a tool that reads a program from its environment (`GIT_EDITOR`,
//! `GIT_SSH_COMMAND`, `RUSTC_WRAPPER`, …) runs any program, as on Copilot. And a redirection is
//! not part of the match: `touch a > /tmp/…/outside` wrote outside the workspace, which OT's
//! format never allows. Deny rules cannot close either: `Shell(*=*)` and `Shell(*>*)` blocked
//! nothing, and a deny list cannot name every variable.
//!
//! ## ACP
//!
//! `cursor-agent acp` asks the client (plan 01a2804e, PR3), but the driver stays headless, so
//! `permission_prompts` is false. Measured on 2026.12.04 with `composer-2.5`: it sent
//! `session/request_permission` for `touch`, waited 5 s for the answer, ran the command on an
//! allow and not on a reject (the model was told; forum.cursor.com/t/153825 did not reproduce). A
//! command the user's own `~/.cursor/cli-config.json` allows runs unasked, redirection included
//! (`Shell(echo)` let `echo hi > out.txt` write). What keeps it headless: `acp` ignores
//! `--add-dir`, so a chat's extra folders would be lost; it takes no `--plugin-dir`, the run's MCP
//! servers; and a headless chat and an ACP session cannot resume each other (`session/load` of a
//! headless id is "not found", `--resume` of an ACP id starts a fresh chat), so a thread that
//! changes access mode would lose its conversation. `--model` before `acp` is honoured, though its
//! ACP ids differ (`composer-2.5[fast=true]`).

pub mod events;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    ModelOption, TokenUsage,
};
use serde_json::{Map, Value, json};

use self::events::{Assistant, Event, Line, ResultEvent, ToolCall, ToolOutcome, parse_line};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt,
    UsageLimit,
};

/// The `cursor-agent` on PATH, or `$OT_CURSOR_BIN`.
pub const BINARY: Binary = Binary {
    name: "cursor-agent",
    aliases: &["agent"],
    override_env: "OT_CURSOR_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://cursor.com/cli",
        commands: &["curl https://cursor.com/install -fsS | bash"],
    },
};

/// The working directory plus three `--add-dir`s, as for Claude.
const MAX_TARGETS: u32 = 4;

/// A snapshot of `cursor-agent models` (2026.11.22): `auto` (its default) and one id per family at
/// its usual effort. The list is per account and long (an id per model × effort × speed); any id
/// it prints is accepted by `--model`, these are what the composer offers.
const MODELS: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("composer-2.5", "Composer 2.5"),
    ("claude-opus-5-5-high", "Claude Opus 5.5 High"),
    ("claude-sonnet-5-5-high", "Claude Sonnet 5.5 High"),
    ("claude-fable-5-2-high", "Claude Fable 5.2 High"),
    ("gpt-5.6-sol-high", "GPT-5.6 Sol High"),
    ("gpt-5.3-codex", "Codex 5.3"),
    ("gemini-4-hydrogen-high", "Gemini 4 Hydrogen High"),
    ("grok-4.7-high", "Grok 4.7 High"),
];

/// The plugin directory a run's MCP servers go in, inside its [`McpFiles`] directory (the paths
/// in [`CursorDriver::mcp_files`] spell it out). The CLI puts it in every server's name:
/// `plugin-ot-<server>`.
const PLUGIN_DIR: &str = "ot";

/// Cursor's CLI, run non-interactively with `cursor-agent --print --output-format stream-json`.
#[derive(Clone, Debug)]
pub struct CursorDriver {
    /// The executable: `cursor-agent`, else its alias `agent`, off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
    /// Where a run's MCP files are written, one directory per set (see the module docs):
    /// `ot-cursor-mcp` in the system temp dir.
    pub mcp_root: PathBuf,
}

impl Default for CursorDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
            mcp_root: std::env::temp_dir().join("ot-cursor-mcp"),
        }
    }
}

/// The files that give one run its MCP servers, by path relative to their directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpFiles {
    pub files: Vec<(&'static str, String)>,
}

impl McpFiles {
    /// The directory under `root` these files go in: named by a hash of them.
    #[must_use]
    pub fn dir(&self, root: &Path) -> PathBuf {
        let mut hasher = std::hash::DefaultHasher::new();
        self.files.hash(&mut hasher);
        root.join(format!("{:016x}", hasher.finish()))
    }

    /// Write the files under `root` and return their directory. Each file is written beside its
    /// place and renamed into it, so a run reading the directory while another writes it never
    /// sees half a file.
    ///
    /// # Errors
    /// When a directory or file cannot be written.
    pub fn write(&self, root: &Path) -> std::io::Result<PathBuf> {
        let dir = self.dir(root);
        for (path, text) in &self.files {
            let path = dir.join(path);
            let parent = path.parent().unwrap_or(&dir);
            std::fs::create_dir_all(parent)?;
            let mut staged = tempfile::NamedTempFile::new_in(parent)?;
            std::io::Write::write_all(&mut staged, text.as_bytes())?;
            staged.persist(&path).map_err(|err| err.error)?;
        }
        Ok(dir)
    }
}

impl CursorDriver {
    /// The argument vector for `request` (already [`RunRequest::adapted`]: the system prompt is in
    /// the prompt), in the order the recordings carry it. The prompt is always last, after `--`.
    /// A run's MCP servers add `--plugin-dir` ([`Self::args_with_plugin`]).
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        Self::args_with_plugin(request, None)
    }

    /// [`Self::args`] loading the plugin at `plugin`, the run's MCP servers ([`Self::mcp_files`]).
    #[must_use]
    pub fn args_with_plugin(request: &RunRequest, plugin: Option<&Path>) -> Vec<String> {
        let mut args: Vec<String> = ["--print", "--output-format", "stream-json"]
            .map(str::to_owned)
            .to_vec();
        if request.partial {
            args.push("--stream-partial-output".to_owned());
        }
        if let Some(cwd) = &request.cwd {
            args.extend(["--workspace".to_owned(), cwd.to_string_lossy().into_owned()]);
        }
        args.push("--trust".to_owned());
        for dir in &request.add_dirs {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        match request.permission {
            PermissionMode::Default => args.extend(["--mode".to_owned(), "ask".to_owned()]),
            PermissionMode::AcceptEdits => {}
            PermissionMode::Auto => args.push("--auto-review".to_owned()),
            PermissionMode::Bypass => args.push("--force".to_owned()),
        }
        if let Session::Resume(id) = &request.session {
            args.extend(["--resume".to_owned(), id.clone()]);
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(plugin) = plugin {
            args.extend([
                "--plugin-dir".to_owned(),
                plugin.to_string_lossy().into_owned(),
            ]);
        }
        args.extend(["--".to_owned(), request.prompt.clone()]);
        args
    }

    /// The files for `mcp`, or `None` when it includes no server (nothing to add: the CLI cannot
    /// leave out the user's own servers anyway).
    #[must_use]
    pub fn mcp_files(mcp: &McpResolution) -> Option<McpFiles> {
        if mcp.included.is_empty() {
            return None;
        }
        let config = json!({ "mcpServers": Self::mcp_servers(mcp) });
        let permissions = json!({ "permissions": { "allow": Self::mcp_allow(mcp), "deny": [] } });
        Some(McpFiles {
            files: vec![
                (
                    "ot/.cursor-plugin/plugin.json",
                    json!({ "name": PLUGIN_DIR }).to_string(),
                ),
                ("ot/.mcp.json", config.to_string()),
                (".cursor/cli.json", permissions.to_string()),
            ],
        })
    }

    /// The plugin's `mcpServers`: a stdio server as `command`, `args`, `env` and an HTTP one as
    /// `url`, `headers`. A secret is `${env:VAR}` (after its prefix).
    #[must_use]
    pub fn mcp_servers(mcp: &McpResolution) -> Value {
        let render = |values: &BTreeMap<String, McpResolvedValue>| -> Map<String, Value> {
            values
                .iter()
                .map(|(key, value)| {
                    let text = match value {
                        McpResolvedValue::Plain { value } => value.clone(),
                        McpResolvedValue::Secret { var, prefix, .. } => {
                            format!("{}${{env:{var}}}", prefix.as_deref().unwrap_or_default())
                        }
                    };
                    (key.clone(), Value::String(text))
                })
                .collect()
        };
        let servers: Map<String, Value> = mcp
            .included
            .iter()
            .map(|spec| {
                let server = match &spec.transport {
                    McpResolvedTransport::Stdio { command, args, env } => json!({
                        "command": command,
                        "args": args,
                        "env": render(env),
                    }),
                    McpResolvedTransport::Http { url, headers } => json!({
                        "url": url,
                        "headers": render(headers),
                    }),
                };
                (spec.name.to_string(), server)
            })
            .collect();
        Value::Object(servers)
    }

    /// The `permissions.allow` rules for `mcp`'s tools: `Mcp(plugin-ot-<server>:<tool>)`, the tool
    /// `*` for a server with every tool allowed.
    #[must_use]
    pub fn mcp_allow(mcp: &McpResolution) -> Vec<String> {
        mcp.included
            .iter()
            .flat_map(|spec| {
                let server = format!("plugin-{PLUGIN_DIR}-{}", spec.name);
                let tools: Vec<&str> = if spec.allowed_tools.iter().any(|tool| tool == "*") {
                    vec!["*"]
                } else {
                    spec.allowed_tools.iter().map(String::as_str).collect()
                };
                tools
                    .into_iter()
                    .map(move |tool| format!("Mcp({server}:{tool})"))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

impl AgentDriver for CursorDriver {
    /// None: `Shell(…)` rules also allow an assignment-prefixed command and any redirection (see
    /// the module docs). Only a run over ACP, which asks the app, could take a list, and the
    /// driver stays headless (module docs, *ACP*).
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Unsupported
    }

    fn id(&self) -> &'static str {
        "cursor"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Cursor".to_owned(),
            models: MODELS
                .iter()
                .map(|(id, name)| ModelOption {
                    id: (*id).to_owned(),
                    name: (*name).to_owned(),
                    is_default: *id == "auto",
                    context_window: None,
                    removed: false,
                })
                .collect(),
            // The model id carries the effort.
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: true,
            native_subagents: false,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    /// cursor-agent assigns its own chat id and has no system-prompt flag.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            system_prompt: SystemPrompt::PromptPrefix,
            cwd_as_add_dir: false,
            close_stdin: true,
            duplex: false,
        }
    }

    fn stage_images(
        &self,
        request: &mut RunRequest,
    ) -> Result<Option<crate::driver::StagedImages>, String> {
        crate::driver::StagedImages::stage_request(request)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request
            .adapted(&self.traits())
            .with_image_paths()
            .with_image_dirs();
        if let Some(effort) = request.effort.as_deref().filter(|e| !e.is_empty()) {
            return Err(format!(
                "cursor-agent has no effort setting ({effort:?}): pick a model id that names one, such as claude-opus-5-5-high"
            ));
        }
        if matches!(request.session, Session::Fork { .. }) {
            return Err("cursor-agent cannot fork a chat".to_owned());
        }
        let mcp_dir = match request.mcp.as_ref().and_then(Self::mcp_files) {
            Some(files) => Some(files.write(&self.mcp_root).map_err(|err| {
                format!(
                    "could not write cursor-agent's MCP config under {}: {err}",
                    self.mcp_root.display()
                )
            })?),
            None => None,
        };
        let plugin = mcp_dir.as_ref().map(|dir| dir.join(PLUGIN_DIR));
        // Outside full access the run's tools are allowed by the `.cursor/cli.json` in the MCP
        // directory, which the CLI reads from its process cwd only (see the module docs). The
        // repository stays the workspace; without one the cwd is the workspace, so it stays.
        let cwd = match (&mcp_dir, request.permission, &request.cwd) {
            (
                Some(dir),
                PermissionMode::Default | PermissionMode::AcceptEdits | PermissionMode::Auto,
                Some(_),
            ) => Some(dir.clone()),
            _ => request.cwd.clone(),
        };
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args_with_plugin(request, plugin.as_deref())
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd,
            env: Vec::new(),
        })
    }

    fn account_source(&self) -> crate::AccountSource {
        crate::AccountSource::CursorStatus
    }

    /// An API key, or another endpoint; a login is found through `HOME` (the macOS Keychain and
    /// `~/.cursor`).
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["CURSOR_API_KEY", "CURSOR_API_ENDPOINT"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CursorDecoder::default())
    }
}

/// Decodes one cursor-agent run.
#[derive(Debug, Default)]
pub struct CursorDecoder {
    /// The `result` was already turned into a `Finished`.
    finished: bool,
    /// The thinking deltas so far, until `thinking.completed`.
    thinking: String,
    /// Tool calls whose `ToolCall` was sent, so a completion without a start still gets one.
    opened: HashSet<String>,
    /// The run called a tool, so it made more than one model call.
    used_tools: bool,
    /// The latest consolidated text segment: the answer. `result.result` glues every segment of the
    /// run together with no separator ("I'll read notes.md.# Notes"), narration included.
    answer: Option<String>,
}

fn other(kind: &str, raw: impl serde::Serialize) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: serde_json::to_value(raw).unwrap_or(Value::Null),
    }
}

/// What a value the model kept as raw JSON is: `malformed/<tag>` when the model knows its tag but
/// the strict parse failed (logged, so a CLI change that breaks a typed shape is noticed),
/// otherwise `unknown_kind` for a tag the model has never seen.
fn unknown_or_malformed<T: Tagged>(unknown_kind: &str, raw: &Value) -> AgentEvent {
    match shape_error::<T>(raw) {
        Some((tag, error)) => {
            tracing::warn!(%tag, %error, "cursor-agent stream-json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether `text` says the account's included usage is spent. Cursor's server writes these
/// (nothing in the CLI's bundle holds them), so this is the wording of Cursor's plans as they
/// describe them, not a recording: "You've hit your usage limit", a spend limit, running out of
/// fast or included requests. A plain rate limit is retried by the CLI and is not one.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "hit your usage limit",
        "reached your usage limit",
        "usage limit reached",
        "hit your limit",
        "spend limit",
        "spending limit",
        "out of fast requests",
        "included usage",
        "included requests",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// A tool result's text: what the tool produced, for people.
fn output_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Object(map) => ["content", "output", "stdout", "message", "error", "reason"]
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .map_or_else(|| value.to_string(), str::to_owned),
        other => other.to_string(),
    }
}

impl CursorDecoder {
    fn assistant(&mut self, assistant: &Assistant) -> Vec<AgentEvent> {
        let text = assistant.text();
        if text.is_empty() {
            return Vec::new();
        }
        if assistant.is_delta() {
            vec![AgentEvent::TextDelta(text)]
        } else {
            self.answer = Some(text.clone());
            vec![AgentEvent::Text(text)]
        }
    }

    fn tool_call(&mut self, call: &ToolCall, raw: &Value) -> Vec<AgentEvent> {
        let id = call.call_id.clone();
        let name = call.name();
        let mut events = Vec::new();
        if self.opened.insert(id.clone()) {
            self.used_tools = true;
            events.push(AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: call.args(),
            });
        }
        match call.subtype.as_str() {
            "started" => {}
            "completed" => match call.outcome() {
                Some(ToolOutcome::Success(value)) => events.push(AgentEvent::ToolResult {
                    id,
                    output: output_of(&value),
                    is_error: false,
                }),
                Some(ToolOutcome::Error(value)) => events.push(AgentEvent::ToolResult {
                    id,
                    output: output_of(&value),
                    is_error: true,
                }),
                Some(ToolOutcome::Rejected(value)) => {
                    let reason = value
                        .get("reason")
                        .and_then(Value::as_str)
                        .filter(|r| !r.is_empty())
                        .unwrap_or("not allowed in this access mode");
                    events.push(AgentEvent::ToolResult {
                        id,
                        output: format!("rejected: {reason}"),
                        is_error: true,
                    });
                    events.push(AgentEvent::PermissionDenied {
                        tool: name,
                        message: reason.to_owned(),
                    });
                }
                None => events.push(AgentEvent::ToolResult {
                    id,
                    output: String::new(),
                    is_error: true,
                }),
            },
            _ => events.push(other("tool_call/unknown_subtype", raw)),
        }
        events
    }

    fn result(&mut self, result: ResultEvent, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("result/after_finished", raw)];
        }
        self.finished = true;
        let text = result.result.unwrap_or_default();
        let outcome = if !result.is_error {
            Outcome::Success
        } else if is_usage_limit(&text) {
            Outcome::UsageLimited(UsageLimit {
                window: None,
                resets_at: None,
            })
        } else {
            Outcome::Error {
                message: if text.trim().is_empty() {
                    "cursor-agent reported an error".to_owned()
                } else {
                    text.clone()
                },
            }
        };
        let usage = result.usage.as_ref().map(TokenUsage::from);
        vec![AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then(|| self.answer.take().unwrap_or(text).trim().to_owned()),
            outcome,
            cost_usd: None,
            turns: None,
            usage,
            // The run's usage sums its model calls; it is the last call's only when there was one.
            last_call_usage: usage.filter(|_| !self.used_tools),
            context_window: None,
        }]
    }

    fn event(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        match event {
            Event::System(system) if system.subtype == "init" => match system.session_id {
                Some(session_id) => vec![AgentEvent::SessionStarted {
                    session_id,
                    model: system.model,
                }],
                None => vec![other("system/init_without_session", raw)],
            },
            Event::System(system) => vec![other(&format!("system/{}", system.subtype), raw)],
            Event::User(raw) => vec![other("user", raw)],
            Event::Thinking(thinking) => match thinking.subtype.as_str() {
                "delta" => {
                    self.thinking
                        .push_str(thinking.text.as_deref().unwrap_or_default());
                    Vec::new()
                }
                "completed" => {
                    let text = std::mem::take(&mut self.thinking);
                    if text.trim().is_empty() {
                        Vec::new()
                    } else {
                        vec![AgentEvent::Thinking(text)]
                    }
                }
                _ => vec![other("thinking/unknown_subtype", raw)],
            },
            Event::Assistant(assistant) => self.assistant(&assistant),
            Event::ToolCall(call) => self.tool_call(&call, raw),
            Event::Result(result) => self.result(result, raw),
        }
    }
}

impl Decoder for CursorDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => {
                    vec![unknown_or_malformed::<Event>("unknown/event", &raw)]
                }
                Open::Known(event) => {
                    let raw = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                    self.event(event, &raw)
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;
    use crate::testing::assert_usage_limited;

    fn request(permission: PermissionMode) -> RunRequest {
        RunRequest {
            permission,
            cwd: Some(PathBuf::from("/work")),
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    fn args(request: &RunRequest) -> anyhow::Result<Vec<String>> {
        let spec = CursorDriver::default()
            .command(request)
            .map_err(anyhow::Error::msg)?;
        Ok(spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect())
    }

    #[test]
    fn each_access_mode_has_its_own_flags() -> anyhow::Result<()> {
        let base = [
            "--print",
            "--output-format",
            "stream-json",
            "--stream-partial-output",
            "--workspace",
            "/work",
            "--trust",
        ];
        let with = |extra: &[&str]| -> Vec<String> {
            base.iter()
                .chain(extra)
                .chain(&["--", "hi"])
                .map(|s| (*s).to_owned())
                .collect()
        };
        assert_eq!(
            args(&request(PermissionMode::Default))?,
            with(&["--mode", "ask"])
        );
        assert_eq!(args(&request(PermissionMode::AcceptEdits))?, with(&[]));
        assert_eq!(args(&request(PermissionMode::Bypass))?, with(&["--force"]));
        Ok(())
    }

    #[test]
    fn allowed_commands_are_refused_since_shell_rules_ignore_assignments() -> anyhow::Result<()> {
        let driver = CursorDriver::default();
        assert!(!driver.capabilities().allowed_commands);
        for entry in ["git status", "git tag *", "touch a"] {
            assert_eq!(
                crate::express_allowed_command(&driver, entry),
                AllowedCommandForm::Unsupported,
                "{entry}"
            );
        }
        // Nothing reaches the command line either.
        for permission in [PermissionMode::Default, PermissionMode::AcceptEdits] {
            let request = RunRequest {
                allowed_commands: vec!["git tag *".to_owned()],
                ..request(permission)
            };
            assert!(!args(&request)?.iter().any(|a| a.contains("Shell(")));
        }
        Ok(())
    }

    #[test]
    fn a_resume_names_the_chat_and_the_system_prompt_is_a_prefix() -> anyhow::Result<()> {
        let request = RunRequest {
            session: Session::Resume("chat-1".to_owned()),
            model: Some("auto".to_owned()),
            append_system_prompt: Some("Be terse.".to_owned()),
            add_dirs: vec![PathBuf::from("/extra")],
            partial: false,
            ..request(PermissionMode::Default)
        };
        let args = args(&request)?;
        let at = |flag: &str| args.iter().position(|a| a == flag);
        assert_eq!(args[at("--resume").unwrap_or(0) + 1], "chat-1");
        assert_eq!(args[at("--model").unwrap_or(0) + 1], "auto");
        assert_eq!(args[at("--add-dir").unwrap_or(0) + 1], "/extra");
        assert!(at("--stream-partial-output").is_none());
        assert_eq!(&args[args.len() - 2..], ["--", "Be terse.\n\nhi"]);
        Ok(())
    }

    #[test]
    fn an_effort_or_a_fork_is_refused_and_an_empty_effort_is_none() {
        let driver = CursorDriver::default();
        let effort = RunRequest {
            effort: Some("high".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(driver.command(&effort).is_err());
        let empty = RunRequest {
            effort: Some(String::new()),
            ..request(PermissionMode::Default)
        };
        assert!(driver.command(&empty).is_ok());
        let fork = RunRequest {
            session: Session::Fork {
                from: "chat-1".to_owned(),
                new: Uuid::nil(),
            },
            ..request(PermissionMode::Default)
        };
        assert!(driver.command(&fork).is_err());
    }

    #[test]
    fn the_capabilities_offer_every_access_mode_and_no_effort() {
        let caps = CursorDriver::default().capabilities();
        assert_eq!(caps.access_modes, ChatAccess::ALL.to_vec());
        assert!(caps.efforts.is_empty());
        assert_eq!(caps.models.iter().filter(|m| m.is_default).count(), 1);
        assert!(!caps.fork);
    }

    fn mcp_set() -> McpResolution {
        use ot_api::domain::{McpName, McpServerSpec};
        let name = |n: &str| n.parse::<McpName>().expect("slug");
        McpResolution {
            included: vec![
                McpServerSpec {
                    name: name("github"),
                    transport: McpResolvedTransport::Http {
                        url: "https://api.githubcopilot.com/mcp/".to_owned(),
                        headers: BTreeMap::from([(
                            "Authorization".to_owned(),
                            McpResolvedValue::Secret {
                                var: "OT_MCP_GITHUB_AUTHORIZATION".to_owned(),
                                prefix: Some("Bearer ".to_owned()),
                                secret_ref: "mcp/x/header:Authorization".to_owned(),
                            },
                        )]),
                    },
                    allowed_tools: vec!["*".to_owned()],
                },
                McpServerSpec {
                    name: name("pg"),
                    transport: McpResolvedTransport::Stdio {
                        command: "uvx".to_owned(),
                        args: vec!["postgres-mcp@0.3.0".to_owned()],
                        env: BTreeMap::from([
                            (
                                "DATABASE_URI".to_owned(),
                                McpResolvedValue::Secret {
                                    var: "OT_MCP_PG_DATABASE_URI".to_owned(),
                                    prefix: None,
                                    secret_ref: "mcp/y/env:DATABASE_URI".to_owned(),
                                },
                            ),
                            (
                                "MODE".to_owned(),
                                McpResolvedValue::Plain {
                                    value: "ro".to_owned(),
                                },
                            ),
                        ]),
                    },
                    allowed_tools: vec!["query".to_owned(), "list_schemas".to_owned()],
                },
            ],
            skipped: Vec::new(),
        }
    }

    fn read_json(path: &Path) -> anyhow::Result<Value> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    #[test]
    fn the_mcp_files_are_a_plugin_and_its_allow_rules_with_references_only() -> anyhow::Result<()> {
        let files = CursorDriver::mcp_files(&mcp_set()).ok_or(anyhow::anyhow!("files"))?;
        let paths: Vec<&str> = files.files.iter().map(|(path, _)| *path).collect();
        assert_eq!(
            paths,
            [
                "ot/.cursor-plugin/plugin.json",
                "ot/.mcp.json",
                ".cursor/cli.json"
            ]
        );
        let file = |path: &str| -> anyhow::Result<Value> {
            let (_, text) = files
                .files
                .iter()
                .find(|(p, _)| *p == path)
                .ok_or(anyhow::anyhow!("{path}"))?;
            Ok(serde_json::from_str(text)?)
        };
        assert_eq!(
            file("ot/.cursor-plugin/plugin.json")?,
            json!({"name": "ot"})
        );
        assert_eq!(
            file("ot/.mcp.json")?,
            json!({"mcpServers": {
                "github": {
                    "url": "https://api.githubcopilot.com/mcp/",
                    "headers": {"Authorization": "Bearer ${env:OT_MCP_GITHUB_AUTHORIZATION}"},
                },
                "pg": {
                    "command": "uvx",
                    "args": ["postgres-mcp@0.3.0"],
                    "env": {"DATABASE_URI": "${env:OT_MCP_PG_DATABASE_URI}", "MODE": "ro"},
                },
            }})
        );
        assert_eq!(
            file(".cursor/cli.json")?,
            json!({"permissions": {
                "allow": [
                    "Mcp(plugin-ot-github:*)",
                    "Mcp(plugin-ot-pg:query)",
                    "Mcp(plugin-ot-pg:list_schemas)",
                ],
                "deny": [],
            }})
        );
        for (_, text) in &files.files {
            for leaked in ["mcp/x/header", "mcp/y/env", "secret_ref"] {
                assert!(!text.contains(leaked), "{leaked} in {text}");
            }
        }
        Ok(())
    }

    #[test]
    fn no_included_server_writes_nothing_and_adds_no_flag() -> anyhow::Result<()> {
        assert_eq!(CursorDriver::mcp_files(&McpResolution::default()), None);
        let root = tempfile::tempdir()?;
        let driver = CursorDriver {
            mcp_root: root.path().join("mcp"),
            ..CursorDriver::default()
        };
        let spec = driver
            .command(&RunRequest {
                mcp: Some(McpResolution::default()),
                ..request(PermissionMode::Default)
            })
            .map_err(anyhow::Error::msg)?;
        assert!(!spec.args.iter().any(|a| a == "--plugin-dir"));
        assert_eq!(spec.cwd, Some(PathBuf::from("/work")));
        assert!(!root.path().join("mcp").exists());
        Ok(())
    }

    #[test]
    fn a_run_with_servers_loads_the_written_plugin_and_moves_the_cwd_unless_forced()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let driver = CursorDriver {
            mcp_root: root.path().to_path_buf(),
            ..CursorDriver::default()
        };
        let dir = CursorDriver::mcp_files(&mcp_set())
            .ok_or(anyhow::anyhow!("files"))?
            .dir(root.path());
        for permission in [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Bypass,
        ] {
            let spec = driver
                .command(&RunRequest {
                    mcp: Some(mcp_set()),
                    ..request(permission)
                })
                .map_err(anyhow::Error::msg)?;
            let args: Vec<String> = spec
                .args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let at = args
                .iter()
                .position(|a| a == "--plugin-dir")
                .ok_or(anyhow::anyhow!("--plugin-dir"))?;
            assert_eq!(args[at + 1], dir.join("ot").to_string_lossy());
            assert_eq!(&args[at + 2..], ["--", "hi"]);
            // The repository stays the workspace whatever the process cwd.
            assert_eq!(
                args[args.iter().position(|a| a == "--workspace").unwrap_or(0) + 1],
                "/work"
            );
            let expected = if permission == PermissionMode::Bypass {
                PathBuf::from("/work")
            } else {
                dir.clone()
            };
            assert_eq!(spec.cwd, Some(expected), "{permission:?}");
        }
        assert_eq!(
            read_json(&dir.join("ot/.mcp.json"))?["mcpServers"]["pg"]["command"],
            "uvx"
        );
        assert!(read_json(&dir.join("ot/.cursor-plugin/plugin.json")).is_ok());
        assert!(read_json(&dir.join(".cursor/cli.json")).is_ok());
        // One directory for the set, however many runs wrote it.
        assert_eq!(std::fs::read_dir(root.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn a_spent_plan_is_a_usage_limit() {
        let line = r#"{"type":"result","subtype":"error","is_error":true,"result":"You've hit your usage limit. Upgrade to Pro+ or wait for your included usage to reset.","session_id":"s-1"}"#;
        let limit = assert_usage_limited(&mut CursorDecoder::default(), &[line]);
        assert_eq!(limit.resets_at, None);
    }
}
