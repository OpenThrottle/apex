//! The Codex driver (`codex exec --json`).
//!
//! Codex has no per-run session id flag: it assigns a thread id and reports it in `thread.started`,
//! which a later turn resumes with `codex exec resume <id>`. It never asks for approval in a
//! headless run, so every access mode is a sandbox (below) with `approval_policy="never"`.
//!
//! | Access | New turn | Resumed turn (`exec resume` has no `--sandbox` or `--add-dir`) |
//! | --- | --- | --- |
//! | supervised | `--sandbox read-only` | `-c sandbox_mode="read-only"` |
//! | auto-accept edits | `--sandbox workspace-write` | `-c sandbox_mode="workspace-write"` |
//! | full access | `--dangerously-bypass-approvals-and-sandbox` | the same flag |
//!
//! Extra directories are `--add-dir` on a new turn and `-c sandbox_workspace_write.writable_roots`
//! on a resumed one (they only matter under `workspace-write`; a read-only sandbox reads the whole
//! disk). The system prompt is `-c developer_instructions=…`, a developer message beside Codex's
//! own instructions. See [`events`] for the stream model.
//!
//! A run's MCP servers ([`RunRequest::mcp`]) are one `-c mcp_servers={…}` override: see
//! [`CodexDriver::mcp_servers`]. Codex merges it into the servers of the user's config.toml (0.172),
//! so unlike Claude's `--strict-mcp-config` the user's own servers stay, and a run's server of the
//! same name wins.
//!
//! ## Allowed commands
//!
//! An automation's allowed commands are not passed (`allowed_commands: false`, plan 01a2804e). Codex
//! reads `prefix_rule(pattern=[…], decision="allow")` rules only from a `rules/*.rules` folder
//! beside a config layer, and no layer can be given per run. Measured on 0.177.3:
//!
//! - The rules themselves would do. Under this driver's `--sandbox read-only` and
//!   `approval_policy="never"`, a command matching an allow rule ran outside the sandbox, and every
//!   other command stayed in it. `prefix_rule(pattern=["touch","ok"])` let `touch ok` and
//!   `touch ok extra1` write in the workspace, while `touch okx` and `touch nope1` were refused.
//!   A plain-word chain is split and each part checked: `echo hi && touch ok extra2` ran with both
//!   parts allowed, and `&&`, `;` or `|` joined to an unlisted `touch` kept the whole command
//!   sandboxed. `FOO=1 touch ok`, `touch ok > file` and `touch ok $(touch x)` are not split, so
//!   they match no rule and stay sandboxed. That is narrower than OT's format, never wider. An
//!   entry without a trailing ` *` would widen to `x *`, since a pattern is a prefix.
//! - No per-run route reaches them. `-p <name>` takes only a plain name and layers
//!   `$CODEX_HOME/<name>.config.toml`, a file in the user's own Codex home whose rules folder is the
//!   user's `~/.codex/rules`. There is no flag, `-c` key or environment variable for a rules file
//!   (`codex execpolicy check --rules` is a test tool only). A project's `.codex/rules` loads only
//!   once the project is trusted, which `--trust` saves to the user's config. A temporary
//!   `CODEX_HOME` does load its `rules/`, but it also holds the login (`auth.json`), the user's
//!   `config.toml` and the sessions `exec resume` reads. A run there would need a copy of the
//!   ChatGPT login, whose token refresh could sign the user's own Codex out, and it would lose the
//!   user's config and the chat's earlier turns.
//!
//! The ACP or app-server route can take the list instead: `codex app-server` sends
//! `item/commandExecution/requestApproval` for a command, which the app can answer from the
//! automation's list (plan 01a2804e, PR3).

pub mod children;
pub mod events;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    McpServerSpec, ModelOption, OutputTail, TokenUsage,
};
use serde_json::{Value, json};

use self::events::{
    AgentMessage, CommandExecution, FileChange, Item, Line, McpToolCall, Status, ThreadEvent,
    TodoList, WebSearch, parse_line,
};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, UsageLimit,
};

/// The `codex` on PATH, or `$OT_CODEX_BIN`.
pub const BINARY: Binary = Binary {
    name: "codex",
    aliases: &[],
    override_env: "OT_CODEX_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://developers.openai.com/codex/cli",
        commands: &["npm i -g @openai/codex", "brew install codex"],
    },
};

/// What `codex debug models` lists for 0.172 (`low` … `max`; one model also takes `ultra`).
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const DEFAULT_EFFORT: &str = "medium";
/// The first visible model of the catalog `codex debug models` prints: what a run uses when the
/// config names none.
const DEFAULT_MODEL: &str = "gpt-6-luna";
/// The working directory plus three `--add-dir`s, as for Claude.
const MAX_TARGETS: u32 = 4;

/// The first release line known to have `codex exec fork`: 0.172.0 forks with the same arguments
/// as 0.177.3, and 0.146.0 has no `exec fork` (checked 2026-12-21; nothing between was at hand).
const FORK_SINCE: (u32, u32) = (0, 172);
/// `context_window` of the visible models in `codex debug models`.
const CONTEXT_WINDOW: u64 = 272_000;

/// Codex, run non-interactively with `codex exec --json`.
#[derive(Clone, Debug)]
pub struct CodexDriver {
    /// The executable: `codex` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for CodexDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

/// `value` as a TOML basic string for a `-c key=value` override. JSON string escapes are TOML's.
fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

impl CodexDriver {
    /// The `mcp_servers` table for `mcp`, as one TOML inline table. A stdio server is `command`, `args` and `env`; an HTTP one `url` and
    /// `http_headers`. Tools other than `*` are its `enabled_tools`, and every tool it keeps is
    /// approved (`default_tools_approval_mode`), as Claude's allowed tools are.
    ///
    /// Secrets stay out of the argv, as references to the env vars the caller sets: Codex forwards
    /// a variable to a stdio server only under its own name (`env_vars`), and reads a header from
    /// one (`env_http_headers`, or `bearer_token_env_var` for `Authorization: Bearer`). A secret it
    /// cannot carry that way (a stdio variable named differently from the one holding it, a header
    /// with another prefix) leaves its server out of the run rather than in it without the secret.
    #[must_use]
    pub fn mcp_servers(mcp: &McpResolution) -> String {
        let servers: Vec<String> = mcp
            .included
            .iter()
            .filter_map(|spec| {
                Self::mcp_server(spec)
                    .map(|table| format!("{}={table}", toml_string(spec.name.as_str())))
            })
            .collect();
        format!("{{{}}}", servers.join(","))
    }

    /// One server of [`Self::mcp_servers`], or `None` when a secret of it cannot be carried.
    fn mcp_server(spec: &McpServerSpec) -> Option<String> {
        let strings = |items: &[String]| -> String {
            let quoted: Vec<String> = items.iter().map(|item| toml_string(item)).collect();
            format!("[{}]", quoted.join(","))
        };
        let table = |pairs: &BTreeMap<String, String>| -> String {
            let fields: Vec<String> = pairs
                .iter()
                .map(|(key, value)| format!("{}={}", toml_string(key), toml_string(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        };
        let mut fields = Vec::new();
        match &spec.transport {
            McpResolvedTransport::Stdio { command, args, env } => {
                let mut plain = BTreeMap::new();
                let mut forwarded = Vec::new();
                for (key, value) in env {
                    match value {
                        McpResolvedValue::Plain { value } => {
                            plain.insert(key.clone(), value.clone());
                        }
                        McpResolvedValue::Secret {
                            var, prefix: None, ..
                        } if var == key => forwarded.push(var.clone()),
                        McpResolvedValue::Secret { .. } => return None,
                    }
                }
                fields.push(format!("command={}", toml_string(command)));
                fields.push(format!("args={}", strings(args)));
                if !plain.is_empty() {
                    fields.push(format!("env={}", table(&plain)));
                }
                if !forwarded.is_empty() {
                    fields.push(format!("env_vars={}", strings(&forwarded)));
                }
            }
            McpResolvedTransport::Http { url, headers } => {
                let mut plain = BTreeMap::new();
                let mut from_env = BTreeMap::new();
                let mut bearer = None;
                for (key, value) in headers {
                    match value {
                        McpResolvedValue::Plain { value } => {
                            plain.insert(key.clone(), value.clone());
                        }
                        McpResolvedValue::Secret {
                            var, prefix: None, ..
                        } => {
                            from_env.insert(key.clone(), var.clone());
                        }
                        McpResolvedValue::Secret {
                            var,
                            prefix: Some(prefix),
                            ..
                        } if key.eq_ignore_ascii_case("authorization") && prefix == "Bearer " => {
                            bearer = Some(var.clone());
                        }
                        McpResolvedValue::Secret { .. } => return None,
                    }
                }
                fields.push(format!("url={}", toml_string(url)));
                if !plain.is_empty() {
                    fields.push(format!("http_headers={}", table(&plain)));
                }
                if !from_env.is_empty() {
                    fields.push(format!("env_http_headers={}", table(&from_env)));
                }
                if let Some(var) = bearer {
                    fields.push(format!("bearer_token_env_var={}", toml_string(&var)));
                }
            }
        }
        if !spec.allowed_tools.iter().any(|tool| tool == "*") {
            fields.push(format!("enabled_tools={}", strings(&spec.allowed_tools)));
        }
        // A headless run never asks (`approval_policy="never"`), and Codex refuses an MCP call that
        // would ask: the server's tools, all allowed ones by now, run without asking.
        fields.push("default_tools_approval_mode=\"approve\"".to_owned());
        Some(format!("{{{}}}", fields.join(",")))
    }

    /// The argument vector for `request`, in the order the recordings carry it.
    ///
    /// A new conversation takes `--sandbox` and `--add-dir`; `exec resume` rejects both (0.167 and
    /// 0.172), so a resumed turn pins the same policy through `-c`. The bypass flag is accepted by
    /// both.
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        // `exec fork` takes the same options as `exec resume`: neither has `--sandbox` or
        // `--add-dir` (0.177.3), so a fork pins the policy through `-c` too.
        let resume = matches!(request.session, Session::Resume(_) | Session::Fork { .. });
        let mut args: Vec<String> = vec!["exec".to_owned()];
        match request.session {
            Session::Resume(_) => args.push("resume".to_owned()),
            Session::Fork { .. } => args.push("fork".to_owned()),
            _ => {}
        }
        args.extend(["--json", "--skip-git-repo-check"].map(str::to_owned));
        let mode = match request.permission {
            PermissionMode::Default => Some("read-only"),
            PermissionMode::AcceptEdits | PermissionMode::Auto => Some("workspace-write"),
            PermissionMode::Bypass => None,
        };
        let auto = request.permission == PermissionMode::Auto;
        match (mode, resume) {
            // Auto: `--approve-for-me` is the workspace-write sandbox, `on-request` approvals and
            // the automatic reviewer in one flag; `exec resume` takes none of them, so the same
            // settings go as config below (plan 01a29438's live tests).
            (Some(_), false) if auto => args.push("--approve-for-me".to_owned()),
            (Some(mode), false) => args.extend(["--sandbox".to_owned(), mode.to_owned()]),
            (Some(mode), true) => {
                args.extend(["-c".to_owned(), format!("sandbox_mode=\"{mode}\"")]);
            }
            (None, _) => args.push("--dangerously-bypass-approvals-and-sandbox".to_owned()),
        }
        // `exec` does not ask, but the user's config.toml may say `on-request`: pin it so a
        // command the sandbox refuses is refused, never waited on.
        if auto {
            if resume {
                args.extend([
                    "-c".to_owned(),
                    "approval_policy=\"on-request\"".to_owned(),
                    "-c".to_owned(),
                    "approvals_reviewer=\"auto_review\"".to_owned(),
                ]);
            }
        } else if mode.is_some() {
            args.extend(["-c".to_owned(), "approval_policy=\"never\"".to_owned()]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["-c".to_owned(), format!("model_reasoning_effort={effort}")]);
        }
        if let Some(system) = &request.append_system_prompt {
            args.extend([
                "-c".to_owned(),
                format!("developer_instructions={}", toml_string(system)),
            ]);
        }
        if !request.add_dirs.is_empty() {
            if resume {
                if mode == Some("workspace-write") {
                    let roots: Vec<String> = request
                        .add_dirs
                        .iter()
                        .map(|dir| toml_string(&dir.to_string_lossy()))
                        .collect();
                    args.extend([
                        "-c".to_owned(),
                        format!(
                            "sandbox_workspace_write.writable_roots=[{}]",
                            roots.join(",")
                        ),
                    ]);
                }
            } else {
                for dir in &request.add_dirs {
                    args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
                }
            }
        }
        if let Some(mcp) = &request.mcp {
            args.extend([
                "-c".to_owned(),
                format!("mcp_servers={}", Self::mcp_servers(mcp)),
            ]);
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        // The turn's images, each its own flag; Codex reads the file and sends it with the prompt.
        for image in &request.images {
            args.extend(["--image".to_owned(), image.to_string_lossy().into_owned()]);
        }
        // `--` ends the options: a prompt starting with `-` is still a prompt.
        args.push("--".to_owned());
        // A fork is told which thread to fork; it reports its own id in `thread.started`.
        if let Session::Resume(id) | Session::Fork { from: id, .. } = &request.session {
            args.push(id.clone());
        }
        args.push(request.prompt.clone());
        args
    }
}

impl AgentDriver for CodexDriver {
    /// None: execpolicy rules load only from a config layer's `rules/` folder, and none can be
    /// given per run (see the module docs). The app-server driver, which asks the app, can take a
    /// list (plan 01a2804e, PR3).
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Unsupported
    }

    fn id(&self) -> &'static str {
        "codex"
    }

    fn fork_version_gated(&self) -> bool {
        true
    }

    /// `exec fork` is in 0.172.0 and 0.177.3 and not in 0.146.0; releases between were not at
    /// hand, so an older (or unreadable) CLI is taken not to have it: the chat forks through the
    /// handoff instead.
    fn fork_unsupported(&self, version: &str) -> Option<String> {
        let found = version.split_whitespace().find_map(|word| {
            let mut parts = word.split('.').map(|p| p.parse::<u32>().ok());
            Some((parts.next()??, parts.next()??))
        });
        (found < Some(FORK_SINCE)).then(|| {
            format!(
                "this Codex has no `exec fork` (needs {}.{} or newer)",
                FORK_SINCE.0, FORK_SINCE.1
            )
        })
    }

    /// OpenAI's prompt caching guide: a cached prefix generally stays active for 5 to 10 minutes of inactivity; the shorter figure is used.
    fn prompt_cache_lifetime(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(300))
    }

    fn capabilities(&self) -> DriverCapabilities {
        let model = |id: &str, name: &str| ModelOption {
            id: id.to_owned(),
            name: name.to_owned(),
            is_default: id == DEFAULT_MODEL,
            context_window: Some(CONTEXT_WINDOW),
            removed: false,
        };
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Codex".to_owned(),
            // `codex debug models` (0.172), the entries it lists; there is no stable, offline way
            // to ask the CLI at runtime, so this is a snapshot.
            models: vec![
                model("gpt-6-luna", "GPT-6-Luna"),
                model("gpt-5.6-terra", "GPT-5.6-Terra"),
                model("gpt-5.6-luna", "GPT-5.6-Luna"),
            ],
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: DEFAULT_EFFORT.to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            // `codex exec fork <id>` (0.172.0 and 0.177.3), on a CLI new enough: see `fork_unsupported`.
            fork: true,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: true,
            native_subagents: true,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    /// Codex assigns its own thread id and reports it in `thread.started`.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            ..DriverTraits::default()
        }
    }

    /// The hook form's flags (`--dangerously-bypass-hook-trust`), right after `exec [resume]`'s
    /// own: the hook itself is the worktree's `.codex/hooks.json`, which the runner writes.
    fn apply_guard(&self, spec: &mut CommandSpec, _hook_command: &str) -> Result<(), String> {
        let Some(crate::GuardMechanism::Hook { args, .. }) =
            crate::driver_guard(self.id()).map(|guard| guard.mechanism)
        else {
            return Ok(());
        };
        let at = spec
            .args
            .iter()
            .position(|arg| arg == "--skip-git-repo-check")
            .ok_or("codex's arguments have no --skip-git-repo-check to follow")?;
        for (offset, arg) in args.iter().enumerate() {
            if !spec.args.iter().any(|given| given == *arg) {
                spec.args.insert(at + 1 + offset, (*arg).into());
            }
        }
        Ok(())
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.adapted(&self.traits());
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "codex has no effort {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request)
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn account_source(&self) -> crate::AccountSource {
        crate::AccountSource::CodexAuthFile
    }

    fn limits_source(&self) -> crate::LimitsSource {
        crate::LimitsSource::CodexRateLimits
    }

    /// An API-key login and an operator-chosen config home; a ChatGPT login is found through
    /// `HOME` (`~/.codex/auth.json`).
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["CODEX_HOME", "OPENAI_API_KEY"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CodexDecoder::with_children(codex_home(|name| {
            std::env::var_os(name)
        })))
    }

    fn decoder_for(&self, spec: &CommandSpec) -> Box<dyn Decoder> {
        let home = codex_home(|name| {
            spec.env
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(name))
        });
        Box::new(CodexDecoder::with_children(home))
    }
}

/// `$CODEX_HOME`, or `~/.codex` (`var` reads the environment).
pub fn codex_home(var: impl Fn(&str) -> Option<OsString>) -> Option<std::path::PathBuf> {
    let set = |name: &str| {
        var(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    set("CODEX_HOME").or_else(|| set("HOME").map(|home| home.join(".codex")))
}

/// Decodes one Codex run.
#[derive(Debug, Default)]
pub struct CodexDecoder {
    /// Codex's own subagents, read from their rollouts ([`children`]).
    children: crate::subagents::Children,
    /// A `Finished` was already sent: an `error` and the `turn.failed` after it are one failure.
    finished: bool,
    /// Tool items whose `ToolCall` was sent, so a completion without a start still gets one.
    opened: HashSet<String>,
    /// The latest assistant message: the turn's answer.
    answer: Option<String>,
    /// The turn ran a tool, so it made more than one model call.
    used_tools: bool,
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
            tracing::warn!(%tag, %error, "codex --json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether `message` (or the raw error) is the ChatGPT plan's usage-limit error: codex words it
/// "You've hit your usage limit. Upgrade to … or try again at …" (also "… for <model>.", and a
/// workspace variant); a structured `codex_error_info` names it `usage_limit_exceeded`.
fn is_usage_limit(message: &str, raw: &Value) -> bool {
    let text = message.replace('\u{2019}', "'").to_lowercase();
    text.contains("hit your usage limit")
        || text.contains("reached your usage limit")
        || text.contains("usage limit reached")
        || raw
            .to_string()
            .to_lowercase()
            .contains("usage_limit_exceeded")
}

/// A reset time the error carries as a number, when it does (`resets_at`, Unix seconds). Codex's
/// message gives it only as local text ("try again at Dec 5th, 2026 3:12 PM"), which is not parsed.
fn resets_at(raw: &Value) -> Option<i64> {
    ["resets_at", "resetsAt"].iter().find_map(|key| {
        raw.get(key)
            .or_else(|| raw.get("error").and_then(|e| e.get(key)))
            .or_else(|| raw.get("codex_error_info").and_then(|e| e.get(key)))
            .and_then(Value::as_i64)
    })
}

fn text_of(content: &Value) -> String {
    match content {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

impl CodexDecoder {
    /// A decoder that reports Codex's own subagents from the rollouts under `codex_home`
    /// ([`children`]); with `None`, none.
    #[must_use]
    pub fn with_children(codex_home: Option<std::path::PathBuf>) -> Self {
        let source = codex_home.map(|home| {
            Box::new(children::Rollouts::new(&home)) as Box<dyn crate::subagents::ChildSource>
        });
        Self {
            children: crate::subagents::Children::new(source),
            ..Self::default()
        }
    }

    /// A terminal error (`error`, `turn.failed`): one `Finished`, once.
    fn failure(&mut self, message: &str, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("error/after_finished", raw)];
        }
        self.finished = true;
        let outcome = if is_usage_limit(message, raw) {
            Outcome::UsageLimited(UsageLimit {
                window: None,
                resets_at: resets_at(raw),
            })
        } else if crate::driver::is_context_overflow(message)
            || crate::driver::is_context_overflow(&raw.to_string())
        {
            Outcome::ContextOverflow {
                message: message.to_owned(),
            }
        } else {
            Outcome::Error {
                message: if message.is_empty() {
                    "codex reported an error".to_owned()
                } else {
                    message.to_owned()
                },
            }
        };
        vec![AgentEvent::Finished {
            outcome,
            result: None,
            cost_usd: None,
            turns: None,
            usage: None,
            last_call_usage: None,
            context_window: None,
        }]
    }

    fn call(&mut self, id: &str, name: &str, input: Value) -> AgentEvent {
        self.used_tools = true;
        self.opened.insert(id.to_owned());
        AgentEvent::ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            input,
        }
    }

    /// The `ToolCall` of a tool item when it starts, or, completing without having started, both.
    fn tool(
        &mut self,
        id: &str,
        name: &str,
        input: Value,
        done: Option<(String, Status)>,
    ) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.opened.contains(id) {
            events.push(self.call(id, name, input));
        }
        if let Some((output, status)) = done {
            events.push(AgentEvent::ToolResult {
                id: id.to_owned(),
                output,
                is_error: status != Status::Completed,
            });
            if status == Status::Declined {
                events.push(AgentEvent::PermissionDenied {
                    tool: name.to_owned(),
                    message: "refused by the sandbox or approval policy".to_owned(),
                });
            }
        }
        events
    }

    /// `item.started` and `item.completed`.
    fn item(&mut self, item: Open<Item>, completed: bool) -> Vec<AgentEvent> {
        let item = match item {
            Open::Known(item) => item,
            Open::Unknown(raw) => return vec![unknown_or_malformed::<Item>("unknown/item", &raw)],
        };
        // A status the model does not know counts as a failure of the item when it completes.
        let status_of = |status: &Open<Status>| match status {
            Open::Known(status) => *status,
            Open::Unknown(_) if completed => Status::Failed,
            Open::Unknown(_) => Status::InProgress,
        };
        match item {
            Item::AgentMessage(AgentMessage { text, .. }) => {
                if completed {
                    self.answer = Some(text.clone());
                    vec![AgentEvent::Text(text)]
                } else {
                    vec![other("item.started/agent_message", text)]
                }
            }
            Item::Reasoning(AgentMessage { text, .. }) => {
                if completed {
                    vec![AgentEvent::Thinking(text)]
                } else {
                    vec![other("item.started/reasoning", text)]
                }
            }
            Item::CommandExecution(CommandExecution {
                id,
                command,
                aggregated_output,
                exit_code,
                status,
            }) => {
                let mut status = status_of(&status);
                // A command that ran and exited non-zero failed whatever the item says.
                if completed && status == Status::Completed && exit_code.is_some_and(|c| c != 0) {
                    status = Status::Failed;
                }
                let done = completed.then_some((aggregated_output, status));
                self.tool(
                    &id,
                    "command_execution",
                    json!({ "command": command }),
                    done,
                )
            }
            Item::FileChange(FileChange {
                id,
                changes,
                status,
            }) => {
                let summary = changes
                    .iter()
                    .map(|c| format!("{} {}", c.kind, c.path))
                    .collect::<Vec<_>>()
                    .join("\n");
                let done = completed.then_some((summary, status_of(&status)));
                self.tool(&id, "file_change", json!({ "changes": changes }), done)
            }
            Item::McpToolCall(McpToolCall {
                id,
                server,
                tool,
                arguments,
                result,
                error,
                status,
            }) => {
                let mut status = status_of(&status);
                let output = match (&error, &result) {
                    (Some(error), _) if !error.is_null() => {
                        status = Status::Failed;
                        error.get("message").map_or_else(|| text_of(error), text_of)
                    }
                    (_, Some(result)) => result
                        .get("content")
                        .map_or_else(|| text_of(result), text_of),
                    _ => String::new(),
                };
                let name = format!("mcp__{server}__{tool}");
                let done = completed.then_some((output, status));
                self.tool(&id, &name, arguments, done)
            }
            Item::WebSearch(WebSearch { id, query }) => {
                let done = completed.then(|| (query.clone(), Status::Completed));
                self.tool(&id, "web_search", json!({ "query": query }), done)
            }
            Item::TodoList(TodoList { id, items }) => {
                let list = items
                    .iter()
                    .map(|i| format!("[{}] {}", if i.completed { "x" } else { " " }, i.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                let done = completed.then_some((list, Status::Completed));
                self.tool(&id, "todo_list", json!({ "items": items }), done)
            }
            // Codex's own subagents: `spawn_agent` names their threads, and a `wait` that
            // completed is when they have news ([`children`]).
            Item::CollabToolCall(call) => {
                let mut events = Vec::new();
                match call.tool.as_str() {
                    "spawn_agent" => {
                        for thread in &call.receiver_thread_ids {
                            self.children.want(
                                thread,
                                Some(call.id.clone()),
                                None,
                                call.prompt.clone(),
                            );
                        }
                        self.children.poll(&mut events);
                    }
                    "wait" if completed => self.children.poll(&mut events),
                    _ => {}
                }
                let kind = if completed {
                    "item.completed/collab_tool_call"
                } else {
                    "item.started/collab_tool_call"
                };
                events.push(other(kind, call));
                events
            }
            Item::Error(error) => vec![other("item/error", error)],
        }
    }

    fn event(&mut self, event: ThreadEvent, raw: &Value) -> Vec<AgentEvent> {
        match event {
            ThreadEvent::ThreadStarted { thread_id } => {
                self.children.run_is(&thread_id);
                vec![AgentEvent::SessionStarted {
                    session_id: thread_id,
                    model: None,
                }]
            }
            ThreadEvent::TurnStarted {} => vec![other("turn.started", raw)],
            // A running command's output so far. codex-cli 0.177.3 sends none (the
            // `slow-command` recording), so it is read for the versions that do.
            ThreadEvent::ItemUpdated { item } => match item {
                Open::Known(Item::CommandExecution(command))
                    if !command.aggregated_output.is_empty() =>
                {
                    vec![AgentEvent::ToolOutput {
                        id: command.id,
                        output: OutputTail::of(&command.aggregated_output).text(),
                    }]
                }
                _ => vec![other("item.updated", raw)],
            },
            ThreadEvent::ItemStarted { item } => self.item(item, false),
            ThreadEvent::ItemCompleted { item } => self.item(item, true),
            ThreadEvent::TurnCompleted { usage } => {
                if self.finished {
                    return vec![other("turn.completed/after_finished", raw)];
                }
                self.finished = true;
                let usage = TokenUsage::from(&usage);
                vec![AgentEvent::Finished {
                    outcome: Outcome::Success,
                    result: self.answer.take().map(|a| a.trim().to_owned()),
                    cost_usd: None,
                    turns: None,
                    usage: Some(usage),
                    // The turn's usage sums its model calls. It is the last call's only when
                    // there was one, which is every turn that ran no tool.
                    last_call_usage: (!self.used_tools).then_some(usage),
                    context_window: None,
                }]
            }
            ThreadEvent::TurnFailed { error } => self.failure(&error.message, raw),
            ThreadEvent::Error(error) => {
                if error
                    .message
                    .trim_start()
                    .to_lowercase()
                    .starts_with("reconnecting")
                {
                    vec![other("error/reconnecting", raw)]
                } else {
                    self.failure(&error.message, raw)
                }
            }
        }
    }
}

impl Decoder for CodexDecoder {
    /// The stream is silent while the run waits on its children, which keep working.
    fn idle(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        self.children.poll_due(&mut events);
        events
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        self.children.poll_due(&mut events);
        let decoded = self.decode_line(line);
        if decoded
            .iter()
            .any(|e| matches!(e, AgentEvent::Finished { .. }))
        {
            // Whatever the children recorded before the run ended goes before its end.
            self.children.poll(&mut events);
        }
        events.extend(decoded);
        events
    }
}

impl CodexDecoder {
    fn decode_line(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => {
                    vec![unknown_or_malformed::<ThreadEvent>("unknown/event", &raw)]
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

    fn request() -> RunRequest {
        RunRequest::new("Reply with exactly: pong", Uuid::nil())
    }

    fn args(request: &RunRequest) -> Vec<String> {
        CodexDriver::args(request)
    }

    fn resumed() -> RunRequest {
        RunRequest {
            session: Session::Resume("thread-1".to_owned()),
            ..request()
        }
    }

    #[test]
    fn the_guard_trusts_the_worktrees_hook_and_keeps_the_prompt_last() -> Result<(), String> {
        let driver = CodexDriver::default();
        for request in [request(), resumed()] {
            let mut spec = driver.command(&request)?;
            let before = spec.args.clone();
            driver.apply_guard(&mut spec, "'/opt/ot' hook pre-tool-use")?;
            driver.apply_guard(&mut spec, "'/opt/ot' hook pre-tool-use")?;
            let at = spec
                .args
                .iter()
                .position(|arg| arg == "--skip-git-repo-check")
                .ok_or("no --skip-git-repo-check")?;
            assert_eq!(
                spec.args
                    .get(at + 1)
                    .map(|arg| arg.to_string_lossy().into_owned()),
                Some("--dangerously-bypass-hook-trust".to_owned())
            );
            assert_eq!(spec.args.len(), before.len() + 1, "added once");
            assert_eq!(spec.args.last(), before.last());
        }
        Ok(())
    }

    #[test]
    fn allowed_commands_are_refused_since_rules_cannot_be_given_per_run() {
        let driver = CodexDriver::default();
        assert!(!driver.capabilities().allowed_commands);
        for entry in ["git status", "git log *", "touch ok"] {
            assert_eq!(
                crate::express_allowed_command(&driver, entry),
                AllowedCommandForm::Unsupported,
                "{entry}"
            );
        }
        // Nothing reaches the command line either.
        for permission in [PermissionMode::Default, PermissionMode::AcceptEdits] {
            let request = RunRequest {
                permission,
                allowed_commands: vec!["git log *".to_owned()],
                ..request()
            };
            assert!(
                !args(&request)
                    .iter()
                    .any(|a| a.contains("git log") || a.contains("rules"))
            );
        }
    }

    fn decode_all(lines: &[&str]) -> Vec<AgentEvent> {
        let mut decoder = CodexDecoder::default();
        lines.iter().flat_map(|line| decoder.decode(line)).collect()
    }

    fn finished(events: &[AgentEvent]) -> Vec<&AgentEvent> {
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Finished { .. }))
            .collect()
    }

    fn mcp_set() -> McpResolution {
        use ot_api::domain::McpName;
        let name = |n: &str| n.parse::<McpName>().expect("slug");
        let secret = |var: &str, prefix: Option<&str>| McpResolvedValue::Secret {
            var: var.to_owned(),
            prefix: prefix.map(str::to_owned),
            secret_ref: "mcp/x/field".to_owned(),
        };
        let plain = |value: &str| McpResolvedValue::Plain {
            value: value.to_owned(),
        };
        McpResolution {
            included: vec![
                McpServerSpec {
                    name: name("browser"),
                    transport: McpResolvedTransport::Stdio {
                        command: "/opt/ot/ot-mcp".to_owned(),
                        args: vec!["--browser".to_owned()],
                        env: BTreeMap::from([(
                            "OTD_SOCKET".to_owned(),
                            plain("/tmp/otd \"x\".sock"),
                        )]),
                    },
                    allowed_tools: vec!["*".to_owned()],
                },
                McpServerSpec {
                    name: name("github"),
                    transport: McpResolvedTransport::Http {
                        url: "https://api.githubcopilot.com/mcp/".to_owned(),
                        headers: BTreeMap::from([
                            (
                                "Authorization".to_owned(),
                                secret("OT_MCP_GITHUB_AUTHORIZATION", Some("Bearer ")),
                            ),
                            ("X-Team".to_owned(), secret("OT_MCP_GITHUB_X_TEAM", None)),
                        ]),
                    },
                    allowed_tools: vec!["get_issue".to_owned()],
                },
                // Its secret sits in a variable of another name: Codex cannot rename it.
                McpServerSpec {
                    name: name("pg"),
                    transport: McpResolvedTransport::Stdio {
                        command: "uvx".to_owned(),
                        args: Vec::new(),
                        env: BTreeMap::from([(
                            "DATABASE_URI".to_owned(),
                            secret("OT_MCP_PG_DATABASE_URI", None),
                        )]),
                    },
                    allowed_tools: vec!["*".to_owned()],
                },
            ],
            skipped: Vec::new(),
        }
    }

    #[test]
    fn an_mcp_set_is_one_override_carrying_only_references() {
        let set = args(&RunRequest {
            mcp: Some(mcp_set()),
            ..request()
        });
        let at = set
            .iter()
            .position(|a| a.starts_with("mcp_servers="))
            .expect("mcp_servers");
        assert_eq!(set[at - 1], "-c");
        assert_eq!(
            set[at],
            concat!(
                r#"mcp_servers={"browser"={command="/opt/ot/ot-mcp",args=["--browser"],"#,
                r#"env={"OTD_SOCKET"="/tmp/otd \"x\".sock"},"#,
                r#"default_tools_approval_mode="approve"},"#,
                r#""github"={url="https://api.githubcopilot.com/mcp/","#,
                r#"env_http_headers={"X-Team"="OT_MCP_GITHUB_X_TEAM"},"#,
                r#"bearer_token_env_var="OT_MCP_GITHUB_AUTHORIZATION","#,
                r#"enabled_tools=["get_issue"],default_tools_approval_mode="approve"}}"#
            )
        );
        // An empty set adds nothing.
        let none = CodexDriver::args(&RunRequest {
            mcp: Some(McpResolution::default()),
            ..request()
        });
        assert!(none.contains(&"mcp_servers={}".to_owned()), "{none:?}");
        // No set leaves Codex's own configuration alone.
        assert!(
            !args(&request())
                .iter()
                .any(|a| a.starts_with("mcp_servers"))
        );
    }

    #[test]
    fn a_new_turn_is_read_only_and_never_asks_by_default() {
        assert_eq!(
            args(&request()),
            [
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "-c",
                "approval_policy=\"never\"",
                "--",
                "Reply with exactly: pong"
            ]
        );
    }

    #[test]
    fn access_modes_map_to_the_sandbox() {
        let accept = RunRequest {
            permission: PermissionMode::AcceptEdits,
            ..request()
        };
        assert_eq!(args(&accept)[3..5], ["--sandbox", "workspace-write"]);
        assert!(args(&accept).contains(&"approval_policy=\"never\"".to_owned()));
        let bypass = RunRequest {
            permission: PermissionMode::Bypass,
            ..request()
        };
        assert_eq!(
            args(&bypass),
            [
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--dangerously-bypass-approvals-and-sandbox",
                "--",
                "Reply with exactly: pong"
            ]
        );
    }

    #[test]
    fn model_and_effort_come_before_the_prompt() {
        let r = RunRequest {
            model: Some("gpt-x".to_owned()),
            effort: Some("high".to_owned()),
            ..request()
        };
        assert_eq!(
            args(&r)[7..],
            [
                "-c",
                "model_reasoning_effort=high",
                "--model",
                "gpt-x",
                "--",
                "Reply with exactly: pong"
            ]
        );
    }

    #[test]
    fn a_fork_is_a_resume_with_the_fork_subcommand() {
        let fork = RunRequest {
            session: Session::Fork {
                from: "thread-1".to_owned(),
                new: Uuid::nil(),
            },
            ..resumed()
        };
        let mut expected = args(&resumed());
        expected[1] = "fork".to_owned();
        assert_eq!(args(&fork), expected);
    }

    #[test]
    fn only_a_cli_with_exec_fork_forks() {
        let driver = CodexDriver::default();
        assert!(driver.fork_unsupported("codex-cli 0.177.3").is_none());
        assert!(driver.fork_unsupported("codex-cli 0.172.0").is_none());
        assert!(driver.fork_unsupported("codex-cli 0.171.9").is_some());
        assert!(
            driver
                .fork_unsupported("codex-cli 0.146.0-alpha.3.1")
                .is_some()
        );
        assert!(driver.fork_unsupported("codex-cli 1.0.0").is_none());
        assert!(driver.fork_unsupported("unreadable").is_some());
    }

    #[test]
    fn a_resumed_turn_pins_the_sandbox_with_config_and_leads_with_the_thread() {
        assert_eq!(
            args(&resumed()),
            [
                "exec",
                "resume",
                "--json",
                "--skip-git-repo-check",
                "-c",
                "sandbox_mode=\"read-only\"",
                "-c",
                "approval_policy=\"never\"",
                "--",
                "thread-1",
                "Reply with exactly: pong"
            ]
        );
        let bypass = RunRequest {
            permission: PermissionMode::Bypass,
            ..resumed()
        };
        assert!(args(&bypass).contains(&"--dangerously-bypass-approvals-and-sandbox".to_owned()));
        assert!(!args(&bypass).iter().any(|a| a.starts_with("sandbox_mode")));
    }

    #[test]
    fn the_system_prompt_is_developer_instructions_as_a_toml_string() {
        let r = RunRequest {
            append_system_prompt: Some("Be \"terse\".\nUppercase.".to_owned()),
            ..request()
        };
        let args = args(&r);
        assert!(
            args.contains(&"developer_instructions=\"Be \\\"terse\\\".\\nUppercase.\"".to_owned())
        );
        // Not a prefix of the prompt: the driver has a flag-like channel for it.
        assert_eq!(
            args.last().map(String::as_str),
            Some("Reply with exactly: pong")
        );
    }

    #[test]
    fn extra_dirs_are_add_dir_on_a_new_turn_and_writable_roots_on_a_resume() {
        let dirs = vec![PathBuf::from("/a b"), PathBuf::from("/c")];
        let new = RunRequest {
            add_dirs: dirs.clone(),
            permission: PermissionMode::AcceptEdits,
            ..request()
        };
        let a = args(&new);
        let flags: Vec<_> = a
            .windows(2)
            .filter(|w| w[0] == "--add-dir")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(flags, ["/a b", "/c"]);
        let resume = RunRequest {
            add_dirs: dirs.clone(),
            permission: PermissionMode::AcceptEdits,
            ..resumed()
        };
        let a = args(&resume);
        assert!(!a.contains(&"--add-dir".to_owned()));
        assert!(a.contains(&"sandbox_workspace_write.writable_roots=[\"/a b\",\"/c\"]".to_owned()));
        // Read-only reads the whole disk: nothing to widen.
        let read_only = RunRequest {
            add_dirs: dirs,
            ..resumed()
        };
        assert!(
            !args(&read_only)
                .iter()
                .any(|a| a.contains("writable_roots"))
        );
    }

    #[test]
    fn a_prompt_that_looks_like_a_flag_stays_a_prompt() {
        let r = RunRequest::new("--help", Uuid::nil());
        assert_eq!(args(&r).last().map(String::as_str), Some("--help"));
        assert_eq!(args(&r)[args(&r).len() - 2], "--");
    }

    #[test]
    fn a_bad_effort_is_refused_and_every_listed_one_accepted() {
        let driver = CodexDriver {
            program: "codex".into(),
        };
        let bad = RunRequest {
            effort: Some("minimal".to_owned()),
            ..request()
        };
        assert!(driver.command(&bad).is_err());
        for effort in EFFORTS {
            let ok = RunRequest {
                effort: Some((*effort).to_owned()),
                ..request()
            };
            assert!(driver.command(&ok).is_ok(), "{effort}");
        }
        let spec = driver.command(&request()).expect("a plain request");
        assert_eq!(spec.program, "codex");
        assert_eq!(driver.id(), "codex");
        assert_eq!(driver.traits().session_ids, SessionIds::Assigned);
    }

    #[test]
    fn capabilities_are_self_consistent() {
        let caps = CodexDriver::default().capabilities();
        assert_eq!(caps.id, "codex");
        assert!(caps.efforts.contains(&caps.default_effort));
        assert_eq!(caps.models.iter().filter(|m| m.is_default).count(), 1);
        assert_eq!(caps.access_modes, ChatAccess::ALL);
        assert_eq!(caps.max_targets, 4);
        assert!(caps.target_required);
    }

    #[test]
    fn the_thread_is_the_session_and_usage_is_split_like_claudes() {
        let events = decode_all(&[
            r#"{"type":"thread.started","thread_id":"t-1"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":" pong "}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":60,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":2}}"#,
        ]);
        assert!(matches!(
            &events[0],
            AgentEvent::SessionStarted { session_id, model: None } if session_id == "t-1"
        ));
        assert!(matches!(&events[1], AgentEvent::Other { kind, .. } if kind == "turn.started"));
        assert_eq!(events[2], AgentEvent::Text(" pong ".to_owned()));
        let usage = TokenUsage {
            input: 40,
            output: 5,
            cache_read: 60,
            cache_creation: 0,
        };
        assert_eq!(
            events[3],
            AgentEvent::Finished {
                outcome: Outcome::Success,
                result: Some("pong".to_owned()),
                cost_usd: None,
                turns: None,
                usage: Some(usage),
                last_call_usage: Some(usage),
                context_window: None,
            }
        );
    }

    #[test]
    fn a_command_is_a_call_then_a_result_and_a_failed_exit_is_an_error() {
        let events = decode_all(&[
            r#"{"type":"item.started","item":{"id":"i3","type":"command_execution","command":"ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"i3","type":"command_execution","command":"ls","aggregated_output":"a\n","exit_code":2,"status":"completed"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}"#,
        ]);
        assert_eq!(
            events[0],
            AgentEvent::ToolCall {
                id: "i3".to_owned(),
                name: "command_execution".to_owned(),
                input: json!({"command": "ls"}),
            }
        );
        assert_eq!(
            events[1],
            AgentEvent::ToolResult {
                id: "i3".to_owned(),
                output: "a\n".to_owned(),
                is_error: true,
            }
        );
        // A tool ran, so the turn's usage is not one call's.
        assert!(matches!(
            &events[2],
            AgentEvent::Finished {
                last_call_usage: None,
                usage: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn a_tool_seen_only_when_it_completes_still_gets_its_call() {
        let events = decode_all(&[
            r#"{"type":"item.completed","item":{"id":"w1","type":"web_search","query":"rust"}}"#,
            r#"{"type":"item.completed","item":{"id":"f1","type":"file_change","changes":[{"path":"a.txt","kind":"add"}],"status":"declined"}}"#,
        ]);
        assert!(matches!(&events[0], AgentEvent::ToolCall { name, .. } if name == "web_search"));
        assert!(matches!(
            &events[1],
            AgentEvent::ToolResult {
                is_error: false,
                ..
            }
        ));
        assert!(matches!(&events[2], AgentEvent::ToolCall { name, .. } if name == "file_change"));
        assert!(
            matches!(&events[3], AgentEvent::ToolResult { is_error: true, output, .. } if output == "add a.txt")
        );
        assert!(
            matches!(&events[4], AgentEvent::PermissionDenied { tool, .. } if tool == "file_change")
        );
    }

    #[test]
    fn an_mcp_call_is_named_like_claudes_and_reasoning_is_thinking() {
        let events = decode_all(&[
            r#"{"type":"item.started","item":{"id":"m1","type":"mcp_tool_call","server":"ot","tool":"get_plan","arguments":{"id":"x"},"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"m1","type":"mcp_tool_call","server":"ot","tool":"get_plan","arguments":{"id":"x"},"result":{"content":[{"type":"text","text":"the plan"}]},"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"r1","type":"reasoning","text":"hmm"}}"#,
        ]);
        assert!(
            matches!(&events[0], AgentEvent::ToolCall { name, input, .. } if name == "mcp__ot__get_plan" && input["id"] == "x")
        );
        assert!(
            matches!(&events[1], AgentEvent::ToolResult { output, is_error: false, .. } if output == "the plan")
        );
        assert_eq!(events[2], AgentEvent::Thinking("hmm".to_owned()));
    }

    #[test]
    fn an_error_and_its_turn_failed_are_one_finished() {
        let events = decode_all(&[
            r#"{"type":"turn.started"}"#,
            r#"{"type":"error","message":"boom"}"#,
            r#"{"type":"turn.failed","error":{"message":"boom"}}"#,
        ]);
        assert_eq!(finished(&events).len(), 1);
        assert!(matches!(
            finished(&events)[0],
            AgentEvent::Finished { outcome: Outcome::Error { message }, .. } if message == "boom"
        ));
        // A turn.failed alone ends the run too, and a late turn.completed is not a second end.
        let alone = decode_all(&[
            r#"{"type":"turn.failed","error":{"message":"x"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}"#,
        ]);
        assert_eq!(finished(&alone).len(), 1);
    }

    #[test]
    fn a_reconnect_notice_does_not_end_the_run() {
        let events = decode_all(&[
            r#"{"type":"error","message":"Reconnecting... 2/5"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}"#,
        ]);
        assert!(
            matches!(&events[0], AgentEvent::Other { kind, .. } if kind == "error/reconnecting")
        );
        assert!(matches!(
            finished(&events)[0],
            AgentEvent::Finished {
                outcome: Outcome::Success,
                ..
            }
        ));
    }

    /// The shape is the documented one (`error` then `turn.failed`, both with the CLI's message);
    /// the wording is codex-cli 0.172's, read from its binary ("You've hit your usage limit. …
    /// or try again at …"). No usage-limit run could be recorded, so the lines are written by hand.
    #[test]
    fn the_chatgpt_plan_usage_limit_is_usage_limited() {
        let message = "You've hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at Dec 5th, 2026 3:12 PM.";
        let error = json!({"type": "error", "message": message}).to_string();
        let failed = json!({"type": "turn.failed", "error": {"message": message}}).to_string();
        let limit = assert_usage_limited(
            &mut CodexDecoder::default(),
            &[
                r#"{"type":"thread.started","thread_id":"t"}"#,
                r#"{"type":"turn.started"}"#,
                &error,
                &failed,
            ],
        );
        assert_eq!(
            limit,
            UsageLimit {
                window: None,
                resets_at: None
            }
        );

        // A curly apostrophe, a per-model limit, a structured code and a numeric reset all count.
        let curly = json!({"type": "turn.failed", "error": {"message": "You\u{2019}ve hit your usage limit for gpt-6-luna."}}).to_string();
        assert_usage_limited(&mut CodexDecoder::default(), &[&curly]);
        let coded = json!({"type": "turn.failed", "error": {"message": "stopped", "codex_error_info": "usage_limit_exceeded", "resets_at": 1_800_000_000}}).to_string();
        let limit = assert_usage_limited(&mut CodexDecoder::default(), &[&coded]);
        assert_eq!(limit.resets_at, Some(1_800_000_000));
    }

    /// codex-rs words `ContextWindowExceeded` "Codex ran out of room in the model's context
    /// window. Start a new thread or clear earlier history before retrying." (its source); no
    /// overflowing run could be recorded, so the lines are written by hand.
    #[test]
    fn a_full_context_window_is_a_context_overflow() {
        let message = "Codex ran out of room in the model's context window. Start a new thread or clear earlier history before retrying.";
        let failed = json!({"type": "turn.failed", "error": {"message": message}}).to_string();
        let events = CodexDecoder::default().decode(&failed);
        assert!(matches!(
            events.last(),
            Some(AgentEvent::Finished {
                outcome: Outcome::ContextOverflow { .. },
                ..
            })
        ));
        // A structured code counts too; a usage limit and a network error do not.
        let coded = json!({"type": "turn.failed", "error": {"message": "stopped", "codex_error_info": "context_window_exceeded"}}).to_string();
        assert!(matches!(
            CodexDecoder::default().decode(&coded).last(),
            Some(AgentEvent::Finished {
                outcome: Outcome::ContextOverflow { .. },
                ..
            })
        ));
        for other in [
            "You've hit your usage limit.",
            "stream disconnected before completion: error sending request for url",
            "exceeded retry limit, last status: 429 Too Many Requests",
        ] {
            let failed = json!({"type": "turn.failed", "error": {"message": other}}).to_string();
            let events = CodexDecoder::default().decode(&failed);
            assert!(!matches!(
                events.last(),
                Some(AgentEvent::Finished {
                    outcome: Outcome::ContextOverflow { .. },
                    ..
                })
            ));
        }
    }

    #[test]
    fn what_the_model_does_not_know_is_kept() {
        let events = decode_all(&[
            r#"{"type":"turn.rewound","n":1}"#,
            r#"{"type":"item.completed","item":{"id":"c","type":"image_generation","tool":"spawn"}}"#,
            r#"{"type":"item.completed","item":{"id":"x","type":"command_execution","command":5,"status":"completed"}}"#,
            "WARNING: noise",
        ]);
        let kinds: Vec<_> = events
            .iter()
            .map(|e| match e {
                AgentEvent::Other { kind, .. } => kind.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "unknown/event",
                "unknown/item",
                "malformed/command_execution",
                "noise"
            ]
        );
    }

    #[test]
    fn an_unknown_status_on_a_completed_item_is_a_failure() {
        let events = decode_all(&[
            r#"{"type":"item.completed","item":{"id":"i","type":"command_execution","command":"x","aggregated_output":"","exit_code":0,"status":"timed_out"}}"#,
        ]);
        assert!(matches!(
            &events[1],
            AgentEvent::ToolResult { is_error: true, .. }
        ));
    }

    #[test]
    fn each_image_is_its_own_flag_before_the_prompt() {
        let images = vec![PathBuf::from("/att/a.png"), PathBuf::from("/att/b b.jpg")];
        for base in [request(), resumed()] {
            let args = args(&RunRequest {
                images: images.clone(),
                ..base
            });
            let flags: Vec<&String> = args
                .windows(2)
                .filter(|w| w[0] == "--image")
                .map(|w| &w[1])
                .collect();
            assert_eq!(flags, ["/att/a.png", "/att/b b.jpg"]);
            let sep = args.iter().position(|a| a == "--").expect("separator");
            assert!(args[..sep].iter().filter(|a| *a == "--image").count() == 2);
            // The prompt goes in as typed: Codex sends the images with it.
            assert_eq!(
                args.last().map(String::as_str),
                Some("Reply with exactly: pong")
            );
        }
        assert!(!args(&request()).contains(&"--image".to_owned()));
        assert!(CodexDriver::default().capabilities().images);
    }
}
