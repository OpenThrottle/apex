//! The GitHub Copilot CLI driver (`copilot -p --output-format json`; `copilot --acp` for a run
//! that asks the app).
//!
//! Copilot enforces the access modes itself: a `-p` run denies every tool request that no rule
//! approves (`tool.execution_complete` with `error.code: "denied"`), apart from shell commands it
//! classes as read-only. Allow-all does not carry into a resumed `-p` turn, so a mode never widens
//! across turns (measured on 1.0.118).
//!
//! | Access | Flags |
//! | --- | --- |
//! | supervised | no allow rule, `--disallow-temp-dir` |
//! | auto-accept edits | `--allow-tool=write`, `--disallow-temp-dir` |
//! | full access | `--allow-all` (tools, paths and URLs) |
//!
//! ## Over ACP
//!
//! A run that asks the app ([`acp::asks_the_app`]: supervised or auto-accept edits, with
//! [`RunRequest::permission_prompts`]) runs `copilot --acp` with the same access, MCP, folder and
//! model flags ([`CopilotDriver::acp_args`]) and goes over ACP ([`crate::acp`]): each tool call no
//! rule approves reaches the app as a permission request, and the app answers one its automation
//! or thread allows. A full-access run, and one that cannot ask, keep `-p`. Measured on 1.0.129
//! (plan 01a2804e): `session/request_permission` came for `touch` and Copilot waited 5 s for the
//! answer, an allow ran it and a reject did not; under `--allow-tool=write` a file was written
//! unasked and the shell still asked; a `-p` session loads over ACP and an ACP session resumes
//! with `--resume`, so a thread may move between the two. ACP assigns the session's id, so a
//! new ACP session is not the `--session-id` OT would have named.
//!
//! Copilot's own subagents are reported over ACP too ([`SessionSubagents`]): each step a subagent
//! makes carries `_meta."github.com/copilot".agentId`, and the session's `events.jsonl` names the
//! `task` call that started it and says when it ended (1.0.129, plan 01a29b70).
//!
//! ## Allowed commands
//!
//! An automation's allowed commands are enforced by the app over ACP (above), not passed natively: a
//! `--allow-tool=shell(…)` rule lets the agent run any program. Measured on 1.0.123, Copilot names
//! a command by its program, plus the first subcommand for git, gh, npm, npx, pnpm, yarn, cargo,
//! go, pip, mvn, gradle, dotnet, swift, bundle, poetry, composer and conda (`git tag`, `touch`), and
//! a rule allows every command with that name, whatever comes after it. So `gh pr create *` could
//! only widen to `shell(gh pr)`. Every part of a compound command is checked, and so is a `$(…)`
//! inside one. But the name ignores a leading variable assignment: under `shell(git tag)`,
//! `GIT_EDITOR="touch pwned" git tag -a v6` ran without asking and ran `touch`, as would
//! `GIT_SSH_COMMAND`, `RUSTC_WRAPPER`, `NODE_OPTIONS` and the like for other tools. No form in OT's
//! format describes that, and no `--deny-tool` rule can stop it, since a deny rule matches the same
//! name. It also ignores options before the subcommand (`git -c user.name=x tag v9` is `git tag`),
//! though `git -c core.pager=…` was refused.
//!
//! OT names the session (`--session-id=<uuid>`) and resumes it with `--resume=<id>`; there is no
//! headless fork. Every run also passes `--no-ask-user` (nobody can answer), `--disable-builtin-mcps`
//! (the built-in GitHub MCP server acts with the user's GitHub credential) and `--sync-session=off`
//! (history otherwise syncs to the GitHub account). No system-prompt flag: the prompt gets a prefix.
//!
//! Login: `copilot login` keeps the token in the Keychain. `COPILOT_GITHUB_TOKEN`, `GH_TOKEN` and
//! `GITHUB_TOKEN` all beat it; the last two are ambient `gh` and CI tokens, so they are not in
//! [`AgentDriver::host_env`] and the subscription login is what a run bills. The Copilot-specific
//! one passes.
//!
//! Tokens are not in the stream: the decoder reads the run's `session.usage_record` lines from
//! `$COPILOT_HOME/session-state/<id>/events.jsonl` when the run ends. Copilot bills AI credits (or
//! premium requests on legacy plans), not dollars, so no cost is reported. See [`events`].
//!
//! ## MCP servers
//!
//! A run's servers ([`RunRequest::mcp`]) are one `--additional-mcp-config=<json>` (an
//! `mcpServers` object, [`CopilotDriver::mcp_config`]): a stdio server is `type: local` with
//! `command`, `args` and `env`, an HTTP one `type: http` with `url` and `headers`. `tools` limits a
//! server to its allowed tools, so the model never sees the others, and `--allow-tool=<server>` (or
//! `<server>(<tool>)` for each allowed tool) lets them run headless in every access mode: with no
//! rule a `-p` run denies the call.
//!
//! Copilot expands `$VAR`, `${VAR}` and `${VAR:-default}` in every string of a server (command,
//! args, URL, env and header values), so a secret is a `${VAR}` reference filled in from the
//! CLI's environment and no value enters the argv. It has no escape (`$$HOME` is `$` and the home
//! directory) but does not expand a value twice, so any other `$` is written as
//! `${OT_COPILOT_DOLLAR}`, which the command's env sets to `$`.
//!
//! The servers are added to the user's own (`~/.copilot/mcp-config.json`, and a trusted folder's
//! `.mcp.json`): there is no strict mode, as with Codex and OpenCode, and leaving them out would
//! take a `--disable-mcp-server` per name. `--additional-mcp-config` is read last, so a run's
//! server of the same name wins. The built-in GitHub servers stay off (`--disable-builtin-mcps`).
//! Copilot names a server's tools `<server>-<tool>`. Its model API reserves some namespaces for
//! Copilot's own tools (`browser`: a turn with a server of that name fails with `400 Invalid Value:
//! 'tools' … reserved namespace 'browser'`), so such a server is passed as `ot-<name>`, and OT's
//! browser tools are `ot-browser-<tool>`. Measured on 1.0.118: env and header secrets
//! expanded, an unlisted tool was hidden, `<server>(<tool>)` allowed only that tool in supervised
//! mode, and a call with no rule was denied.

pub mod events;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    ModelOption, OutputTail, TokenUsage,
};
use serde_json::{Map, Value, json};

use self::events::{Event, Line, RunResult, ShellOutput, ToolComplete, last_run_usage, parse_line};
use crate::acp::{self, AcpDecoder, AcpRun};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AccountSource, AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder,
    DriverTraits, HostEnv, Install, Open, Outcome, PermissionDecision, PermissionMode, RunRequest,
    Session, SessionIds, SystemPrompt, UsageLimit,
};

/// The `copilot` on PATH, or `$OT_COPILOT_BIN`.
pub const BINARY: Binary = Binary {
    name: "copilot",
    aliases: &[],
    override_env: "OT_COPILOT_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli",
        commands: &[
            "curl -fsSL https://gh.io/copilot-install | bash",
            "npm i -g @github/copilot",
        ],
    },
};

/// Copilot Fusion: the service picks the model from what the plan offers. The only model a free
/// plan has; a paid plan takes any model id `copilot --model` accepts.
const DEFAULT_MODEL: &str = "auto";
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;
/// The variable a literal `$` in a run's MCP config is written as (see the module docs).
const DOLLAR_VAR: &str = "OT_COPILOT_DOLLAR";

/// GitHub Copilot, run non-interactively with `copilot -p --output-format json`.
#[derive(Clone, Debug)]
pub struct CopilotDriver {
    /// The executable: `copilot` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for CopilotDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

/// Where Copilot keeps its state: `$COPILOT_HOME`, else `~/.copilot`.
#[must_use]
pub fn copilot_home(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    set("COPILOT_HOME").or_else(|| ot_platform::home_from(&var).map(|home| home.join(".copilot")))
}

impl CopilotDriver {
    /// The argument vector for `request` (already adapted: the system prompt is in the prompt), in
    /// the order the recordings carry it.
    ///
    /// # Errors
    ///
    /// For a fork: Copilot forks only interactively (`/fork`).
    pub fn args(request: &RunRequest) -> Result<Vec<String>, String> {
        Self::args_for(request, false)
    }

    /// [`Self::args`] for a run over ACP: `--acp` in place of the prompt and the output format,
    /// and no session flag, since the session is opened or loaded over the protocol. The access,
    /// MCP, folder and model flags are the same.
    ///
    /// # Errors
    ///
    /// As [`Self::args`].
    pub fn acp_args(request: &RunRequest) -> Result<Vec<String>, String> {
        Self::args_for(request, true)
    }

    fn args_for(request: &RunRequest, over_acp: bool) -> Result<Vec<String>, String> {
        let mut args = if over_acp {
            vec!["--acp".to_owned()]
        } else {
            vec![
                format!("--prompt={}", request.prompt),
                "--output-format".to_owned(),
                "json".to_owned(),
            ]
        };
        args.extend([
            "--no-ask-user".to_owned(),
            "--disable-builtin-mcps".to_owned(),
            "--sync-session=off".to_owned(),
        ]);
        match request.permission {
            PermissionMode::Default => args.push("--disallow-temp-dir".to_owned()),
            PermissionMode::AcceptEdits => {
                args.extend(["--allow-tool=write", "--disallow-temp-dir"].map(str::to_owned));
            }
            // Copilot's safety judge works in prompt mode only, so an Auto run is never over ACP
            // (`asks_the_app`): it approves what it judges safe and denies the rest.
            PermissionMode::Auto => {
                args.extend(["--assisted-approval", "--disallow-temp-dir"].map(str::to_owned));
            }
            PermissionMode::Bypass => args.push("--allow-all".to_owned()),
        }
        if request.no_tools {
            // An empty allowlist: the model is shown no tool, the user's MCP servers' included
            // (measured on 1.0.123).
            args.push("--available-tools=".to_owned());
        } else if let Some(mcp) = request.mcp.as_ref().filter(|mcp| !mcp.included.is_empty()) {
            args.push(format!("--additional-mcp-config={}", Self::mcp_config(mcp)));
            args.extend(
                Self::mcp_allow(mcp)
                    .into_iter()
                    .map(|rule| format!("--allow-tool={rule}")),
            );
        }
        for dir in &request.add_dirs {
            args.push(format!("--add-dir={}", dir.to_string_lossy()));
        }
        // Over ACP the images are blocks of the prompt instead.
        if !over_acp {
            for image in &request.images {
                args.push(format!("--attachment={}", image.to_string_lossy()));
            }
        }
        match &request.session {
            Session::Fork { .. } => {
                return Err("copilot cannot fork a session non-interactively".to_owned());
            }
            _ if over_acp => {}
            Session::New(id) => args.push(format!("--session-id={id}")),
            Session::Resume(id) => args.push(format!("--resume={id}")),
        }
        if let Some(model) = &request.model {
            args.push(format!("--model={model}"));
        }
        Ok(args)
    }

    /// The `--additional-mcp-config` JSON for `mcp`: `{"mcpServers": …}`, a secret as `${VAR}`
    /// (after its prefix) and any other `$` as `${OT_COPILOT_DOLLAR}`.
    #[must_use]
    pub fn mcp_config(mcp: &McpResolution) -> Value {
        let render = |values: &BTreeMap<String, McpResolvedValue>| -> Map<String, Value> {
            values
                .iter()
                .map(|(key, value)| {
                    let text = match value {
                        McpResolvedValue::Plain { value } => literal(value),
                        McpResolvedValue::Secret { var, prefix, .. } => format!(
                            "{}${{{var}}}",
                            literal(prefix.as_deref().unwrap_or_default())
                        ),
                    };
                    (key.clone(), Value::String(text))
                })
                .collect()
        };
        let servers: Map<String, Value> = mcp
            .included
            .iter()
            .map(|spec| {
                let tools = if spec.allowed_tools.iter().any(|tool| tool == "*") {
                    vec!["*".to_owned()]
                } else {
                    spec.allowed_tools.clone()
                };
                let server = match &spec.transport {
                    McpResolvedTransport::Stdio { command, args, env } => json!({
                        "type": "local",
                        "command": literal(command),
                        "args": args.iter().map(|arg| literal(arg)).collect::<Vec<_>>(),
                        "env": render(env),
                        "tools": tools,
                    }),
                    McpResolvedTransport::Http { url, headers } => json!({
                        "type": "http",
                        "url": literal(url),
                        "headers": render(headers),
                        "tools": tools,
                    }),
                };
                (server_name(&spec.name.to_string()), server)
            })
            .collect();
        json!({ "mcpServers": servers })
    }

    /// The `--allow-tool` rules for `mcp`'s tools: `<server>` for a server with every tool
    /// allowed, else `<server>(<tool>)` for each allowed one.
    #[must_use]
    pub fn mcp_allow(mcp: &McpResolution) -> Vec<String> {
        mcp.included
            .iter()
            .flat_map(|spec| {
                let name = server_name(&spec.name.to_string());
                if spec.allowed_tools.iter().any(|tool| tool == "*") {
                    vec![name]
                } else {
                    spec.allowed_tools
                        .iter()
                        .map(|tool| format!("{name}({tool})"))
                        .collect()
                }
            })
            .collect()
    }
}

/// The tool namespaces Copilot's model API keeps for its own tools: a server named one of these
/// fails every turn with `400 … not allowed in reserved namespace`, so it is passed as `ot-<name>`.
const RESERVED_NAMES: [&str; 1] = ["browser"];

/// The name a run's server `name` is given in Copilot's config and allow rules.
fn server_name(name: &str) -> String {
    if RESERVED_NAMES.contains(&name) {
        format!("ot-{name}")
    } else {
        name.to_owned()
    }
}

/// `text` as Copilot reads it back: each `${NAME}` (or `${NAME:-default}`) reference stays for
/// the CLI to expand, and every other `$` becomes `${OT_COPILOT_DOLLAR}`.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let len = reference_len(tail).unwrap_or(0);
        if len > 0 {
            out.push_str(&tail[..len]);
            rest = &tail[len..];
        } else {
            out.push_str(&format!("${{{DOLLAR_VAR}}}"));
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// The length of the `${NAME}` or `${NAME:-default}` reference `tail` starts with, if it does.
fn reference_len(tail: &str) -> Option<usize> {
    let inner = tail.strip_prefix("${")?;
    let end = inner.find('}')?;
    let inner = &inner[..end];
    let name = inner.split_once(":-").map_or(inner, |(name, _)| name);
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some(end + 3)
}

impl AgentDriver for CopilotDriver {
    /// Every entry is refused natively: a `--allow-tool=shell(…)` rule also allows the command
    /// behind any variable assignment, which can run any program (see the module docs). Unused
    /// now that Copilot asks the app (`permission_prompts`), which enforces the list itself.
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Unsupported
    }

    fn id(&self) -> &'static str {
        "copilot"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "GitHub Copilot".to_owned(),
            models: vec![ModelOption {
                id: DEFAULT_MODEL.to_owned(),
                name: "Auto".to_owned(),
                is_default: true,
                context_window: None,
                removed: false,
            }],
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: false,
            // Over ACP (plan 01a2804e, PR3), live-tested on 1.0.129: see the module docs.
            permission_prompts: true,
            steer: false,
            native_compact: false,
            // Enforced by the app, which answers a request its automation allows (over ACP). The
            // native `shell(…)` rules stay unused: see the module docs.
            allowed_commands: true,
            hide_skills: false,
            no_tools: true,
            mcp: true,
            images: true,
            native_subagents: true,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    fn account_source(&self) -> AccountSource {
        AccountSource::CopilotConfig
    }

    /// OT names the session; there is no system-prompt flag.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Requested,
            system_prompt: SystemPrompt::PromptPrefix,
            cwd_as_add_dir: false,
            close_stdin: true,
            duplex: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.adapted(&self.traits());
        if let Some(effort) = request.effort.as_deref().filter(|e| !e.is_empty()) {
            return Err(format!(
                "copilot's auto model has no effort setting ({effort:?})"
            ));
        }
        let args = if acp::asks_the_app(request) {
            AcpRun::from_request(request)?;
            Self::acp_args(request)?
        } else {
            Self::args(request)?
        };
        Ok(CommandSpec {
            program: self.program.clone(),
            args: args.into_iter().map(OsString::from).collect(),
            cwd: request.cwd.clone(),
            env: vec![
                // A resume otherwise moves to the directory the session was recorded in.
                ("COPILOT_DISABLE_RESUME_AUTO_CD".into(), "1".into()),
                // A literal `$` in the run's MCP config (see the module docs).
                (DOLLAR_VAR.into(), "$".into()),
            ],
        })
    }

    /// `GH_TOKEN` and `GITHUB_TOKEN` are deliberately absent: they would bill whichever account
    /// `gh` or CI is logged in as, not the user's `copilot login`.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["COPILOT_HOME", "COPILOT_GITHUB_TOKEN", "COPILOT_GH_HOST"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CopilotDecoder::new(copilot_home(|name| {
            std::env::var_os(name)
        })))
    }

    /// A run that asks the app goes over ACP ([`acp::asks_the_app`]).
    fn duplex_for(&self, request: &RunRequest) -> bool {
        acp::asks_the_app(request)
    }

    fn stdin_prelude(&self, request: &RunRequest) -> Vec<String> {
        if acp::asks_the_app(request) {
            acp::prelude()
        } else {
            Vec::new()
        }
    }

    fn permission_response(
        &self,
        request_id: &str,
        decision: &PermissionDecision,
    ) -> Option<String> {
        acp::permission_response(request_id, decision)
    }

    /// The model is a flag ([`CopilotDriver::acp_args`]) and the access mode its rules, so the
    /// ACP session sets neither.
    fn run_decoder(&self, request: &RunRequest, spec: &CommandSpec) -> Box<dyn Decoder> {
        if acp::asks_the_app(request)
            && let Ok(mut run) = AcpRun::from_request(request)
        {
            run.hidden_commands = HIDDEN_COMMANDS;
            let home = copilot_home(|name| std::env::var_os(name));
            return Box::new(Self::acp_decoder(run, home));
        }
        self.decoder_for(spec)
    }
}

impl CopilotDriver {
    /// The decoder of a run over ACP, which reports Copilot's own subagents from
    /// `$COPILOT_HOME` (`home`): see [`SessionSubagents`].
    #[must_use]
    pub fn acp_decoder(run: AcpRun, home: Option<PathBuf>) -> AcpDecoder {
        let decoder = AcpDecoder::new(run);
        match home {
            Some(home) => decoder.with_subagents(Box::new(SessionSubagents { home })),
            None => decoder,
        }
    }
}

/// Copilot's subagents over ACP (plan 01a29b70). Each step a subagent makes carries
/// `_meta."github.com/copilot".agentId`, but nothing in the stream says which `task` call
/// started it or when it ended; the session's own `events.jsonl` does
/// ([`events::subagent_record`]).
#[derive(Debug)]
pub struct SessionSubagents {
    /// `$COPILOT_HOME`.
    pub home: PathBuf,
}

impl acp::SubagentRecords for SessionSubagents {
    fn meta_key(&self) -> &'static str {
        "github.com/copilot"
    }

    fn record(&self, session: &str, agent: &str) -> Option<acp::SubagentRecord> {
        // The id names a folder: nothing that could leave `session-state`.
        if session.is_empty()
            || !session
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return None;
        }
        let path = self
            .home
            .join("session-state")
            .join(session)
            .join("events.jsonl");
        let text = std::fs::read_to_string(path).ok()?;
        events::subagent_record(&text, agent)
    }
}

/// Decodes one Copilot run.
#[derive(Debug, Default)]
pub struct CopilotDecoder {
    /// `$COPILOT_HOME`, where the run's token counts are read from when it ends.
    home: Option<PathBuf>,
    finished: bool,
    session: Option<String>,
    /// The latest non-empty message: the answer.
    answer: Option<String>,
    /// Tool names by call id, for a denial.
    tools: HashMap<String, String>,
    /// The output tail of each running shell call: Copilot sends only what is new.
    outputs: HashMap<String, OutputTail>,
    /// The latest `session.error`.
    error: Option<String>,
    /// That error's `errorType` was `context_limit`: Copilot's own category for a context its
    /// compact-and-retry could not shrink (1.0.129's `session-events.schema.json`).
    context_limit: bool,
    aborted: bool,
    /// `assistant.turn_start`s: model calls.
    calls: u32,
    /// The prompt of each `task` call, by call id: what a subagent it starts was asked.
    task_prompts: HashMap<String, String>,
}

fn other(kind: &str, raw: impl serde::Serialize) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: serde_json::to_value(raw).unwrap_or(Value::Null),
    }
}

fn unknown_or_malformed<T: Tagged>(unknown_kind: &str, raw: &Value) -> AgentEvent {
    match shape_error::<T>(raw) {
        Some((tag, error)) => {
            tracing::warn!(%tag, %error, "copilot json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether `text` is one of Copilot's usage limits (`copilot help limits`, `help billing`): a rate
/// limit on the model, the session or the week, or a spent plan.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "hit the rate limit",
        "hit your rate limit",
        "your session rate limit",
        "your weekly rate limit",
        "quota",
        "100% used",
        "session limit reached",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

fn add(a: TokenUsage, b: TokenUsage) -> TokenUsage {
    TokenUsage {
        input: a.input.saturating_add(b.input),
        output: a.output.saturating_add(b.output),
        cache_read: a.cache_read.saturating_add(b.cache_read),
        cache_creation: a.cache_creation.saturating_add(b.cache_creation),
    }
}

impl CopilotDecoder {
    /// A decoder that reads token counts from `home`'s session state; `None` reports none.
    #[must_use]
    pub fn new(home: Option<PathBuf>) -> Self {
        Self {
            home,
            ..Self::default()
        }
    }

    fn events_file(&self, session: &str) -> Option<PathBuf> {
        // A session id is a UUID; anything with a path separator is not read.
        if session.is_empty() || session.contains(['/', '\\']) || session.contains("..") {
            return None;
        }
        Some(
            self.home
                .as_deref()?
                .join("session-state")
                .join(session)
                .join("events.jsonl"),
        )
    }

    fn tool_complete(&mut self, done: ToolComplete) -> Vec<AgentEvent> {
        self.outputs.remove(&done.tool_call_id);
        let mut events = Vec::new();
        if done.success {
            events.push(AgentEvent::ToolResult {
                id: done.tool_call_id,
                output: done.result.map(|r| r.content).unwrap_or_default(),
                is_error: false,
            });
            return events;
        }
        let error = done.error.unwrap_or_else(|| events::ToolError {
            message: "tool error".to_owned(),
            code: None,
        });
        let tool = self
            .tools
            .get(&done.tool_call_id)
            .cloned()
            .unwrap_or_default();
        events.push(AgentEvent::ToolResult {
            id: done.tool_call_id,
            output: error.message.clone(),
            is_error: true,
        });
        if error.code.as_deref() == Some("denied") {
            events.push(AgentEvent::PermissionDenied {
                tool,
                message: error.message,
            });
        }
        events
    }

    fn finish(&mut self, result: &RunResult, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("result/after_finished", raw)];
        }
        self.finished = true;
        let session = result.session_id.clone().or_else(|| self.session.clone());
        let records = session
            .as_deref()
            .and_then(|s| self.events_file(s))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| last_run_usage(&text))
            .unwrap_or_default();
        let usage = records.iter().map(TokenUsage::from).reduce(add);
        let last = records.last();
        let outcome = match (&self.error, result.exit_code) {
            (Some(message), _) if is_usage_limit(message) => Outcome::UsageLimited(UsageLimit {
                window: None,
                resets_at: None,
            }),
            (Some(message), _) if self.context_limit => Outcome::ContextOverflow {
                message: message.clone(),
            },
            (Some(message), _) => crate::driver::error_outcome(message.clone()),
            (None, Some(0)) if !self.aborted => Outcome::Success,
            (None, _) if self.aborted => Outcome::Error {
                message: "copilot run cancelled".to_owned(),
            },
            (None, code) => Outcome::Error {
                message: format!("copilot exited {}", code.unwrap_or(-1)),
            },
        };
        let turns = u32::try_from(records.len())
            .ok()
            .filter(|n| *n > 0)
            .or((self.calls > 0).then_some(self.calls));
        vec![AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then(|| self.answer.take())
                .flatten(),
            outcome,
            cost_usd: None,
            turns,
            usage,
            last_call_usage: last.map(TokenUsage::from),
            context_window: last.and_then(|r| r.max_prompt_tokens),
        }]
    }

    fn shell_output(&mut self, output: ShellOutput) -> Vec<AgentEvent> {
        let tail = self.outputs.entry(output.tool_call_id.clone()).or_default();
        tail.push(&output.text);
        let text = tail.text();
        if text.is_empty() {
            return Vec::new();
        }
        vec![AgentEvent::ToolOutput {
            id: output.tool_call_id,
            output: text,
        }]
    }

    fn event(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        match event {
            Event::SessionStart(start) => {
                self.session = Some(start.data.session_id.clone());
                vec![AgentEvent::SessionStarted {
                    session_id: start.data.session_id,
                    model: None,
                }]
            }
            // A resumed session reports no id here; `result` carries it.
            Event::SessionResume(_) => vec![other("session.resume", raw)],
            Event::AutoModeResolved(_) => vec![other("session.auto_mode_resolved", raw)],
            Event::TurnStart(_) => {
                self.calls += 1;
                vec![other("assistant.turn_start", raw)]
            }
            Event::TurnEnd(_) => vec![other("assistant.turn_end", raw)],
            Event::MessageDelta(delta) if delta.data.delta_content.is_empty() => Vec::new(),
            Event::MessageDelta(delta) => vec![AgentEvent::TextDelta(delta.data.delta_content)],
            Event::Message(message) => {
                let text = message.data.content.trim();
                if text.is_empty() {
                    return Vec::new();
                }
                self.answer = Some(text.to_owned());
                vec![AgentEvent::Text(text.to_owned())]
            }
            Event::Reasoning(reasoning) if reasoning.data.content.trim().is_empty() => Vec::new(),
            Event::Reasoning(reasoning) => vec![AgentEvent::Thinking(reasoning.data.content)],
            Event::ToolStart(start) => {
                let start = start.data;
                if start.tool_name == "task"
                    && let Some(prompt) = start.arguments.get("prompt").and_then(Value::as_str)
                {
                    self.task_prompts
                        .insert(start.tool_call_id.clone(), prompt.to_owned());
                }
                self.tools
                    .insert(start.tool_call_id.clone(), start.tool_name.clone());
                vec![AgentEvent::ToolCall {
                    id: start.tool_call_id,
                    name: start.tool_name,
                    input: start.arguments,
                }]
            }
            Event::ShellOutput(output) => self.shell_output(output.data),
            Event::ToolComplete(done) => self.tool_complete(done.data),
            Event::SessionError(error) => {
                self.error = Some(error.data.message.clone());
                self.context_limit = error.data.error_type.as_deref() == Some("context_limit");
                vec![other("session.error", raw)]
            }
            Event::Abort(_) => {
                self.aborted = true;
                vec![other("abort", raw)]
            }
            Event::Result(result) => self.finish(&result, raw),
            Event::SubagentStarted(start) => {
                let start = start.data;
                let Some(id) = agent_id(raw) else {
                    return vec![other("subagent.started", raw)];
                };
                let title = start
                    .agent_description
                    .filter(|t| !t.trim().is_empty())
                    .or(start.agent_display_name)
                    .unwrap_or_else(|| "Subagent".to_owned());
                vec![AgentEvent::SubagentStarted {
                    id,
                    parent: None,
                    prompt: self.task_prompts.get(&start.tool_call_id).cloned(),
                    call_id: Some(start.tool_call_id),
                    title,
                }]
            }
            Event::SubagentFailed(failed) => match agent_id(raw) {
                Some(id) => vec![AgentEvent::SubagentEnded {
                    id,
                    outcome: crate::SubagentOutcome::Failed {
                        message: failed.data.error,
                    },
                }],
                None => vec![other("subagent.failed", raw)],
            },
            Event::SubagentCompleted(_) => match agent_id(raw) {
                Some(id) => vec![AgentEvent::SubagentEnded {
                    id,
                    outcome: crate::SubagentOutcome::Completed,
                }],
                None => vec![other("subagent.completed", raw)],
            },
        }
    }

    /// An event a subagent caused (its `agentId`): its steps are the subagent's, and none of
    /// them is the run's answer, model call or token count.
    fn subagent_event(&mut self, id: String, event: Event, raw: &Value) -> Vec<AgentEvent> {
        let steps = match event {
            Event::Message(message) => {
                let text = message.data.content.trim();
                if text.is_empty() {
                    return Vec::new();
                }
                vec![AgentEvent::Text(text.to_owned())]
            }
            Event::Reasoning(reasoning) if !reasoning.data.content.trim().is_empty() => {
                vec![AgentEvent::Thinking(reasoning.data.content)]
            }
            Event::ToolStart(start) => {
                let start = start.data;
                self.tools
                    .insert(start.tool_call_id.clone(), start.tool_name.clone());
                vec![AgentEvent::ToolCall {
                    id: start.tool_call_id,
                    name: start.tool_name,
                    input: start.arguments,
                }]
            }
            Event::ShellOutput(output) => self.shell_output(output.data),
            Event::ToolComplete(done) => self.tool_complete(done.data),
            Event::SubagentCompleted(_) | Event::SubagentFailed(_) | Event::SubagentStarted(_) => {
                return self.event(event, raw);
            }
            // Its model calls, deltas and turn marks are not the run's.
            _ => return Vec::new(),
        };
        steps
            .into_iter()
            .map(|step| match step {
                AgentEvent::Text(_)
                | AgentEvent::Thinking(_)
                | AgentEvent::ToolCall { .. }
                | AgentEvent::ToolOutput { .. }
                | AgentEvent::ToolResult { .. } => AgentEvent::Subagent {
                    id: id.clone(),
                    event: Box::new(step),
                },
                other => other,
            })
            .collect()
    }
}

/// The subagent an event belongs to: its top-level `agentId`.
fn agent_id(raw: &Value) -> Option<String> {
    raw.get("agentId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

impl Decoder for CopilotDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Status(tag)) => vec![other(&format!("status/{tag}"), Value::Null)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => vec![unknown_or_malformed::<Event>("unknown/event", &raw)],
                Open::Known(event) => {
                    let raw = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                    match agent_id(&raw) {
                        Some(id) => self.subagent_event(id, event, &raw),
                        None => self.event(event, &raw),
                    }
                }
            },
        }
    }
}

/// The path of a session's `events.jsonl` under `home`, for tests and the recorder.
#[must_use]
pub fn events_path(home: &Path, session: &str) -> PathBuf {
    home.join("session-state")
        .join(session)
        .join("events.jsonl")
}

/// Copilot commands that change what the app owns (the session, its access, model, folders and
/// MCP servers) or manage its terminal UI.
const HIDDEN_COMMANDS: &[&str] = &[
    "add-dir",
    "allow-all",
    "autopilot",
    "clear",
    "compact",
    "cwd",
    "mcp",
    "memory",
    "model",
    "permissions",
    "plugin",
    "remote",
    "remove-dir",
    "rename",
    "reset-allowed-tools",
    "sandbox",
    "session",
    "share",
    "skills",
    "subconscious",
];

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::testing::{
        assert_context_overflow, assert_not_context_overflow, assert_usage_limited,
    };

    fn request(permission: PermissionMode) -> RunRequest {
        RunRequest {
            permission,
            cwd: Some(crate::testing::work_dir()),
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    fn args(request: &RunRequest) -> Vec<String> {
        CopilotDriver::args(request).unwrap_or_default()
    }

    #[test]
    fn each_access_mode_maps_to_its_rules() {
        let supervised = args(&request(PermissionMode::Default));
        assert!(!supervised.iter().any(|a| a.starts_with("--allow")));
        assert!(supervised.contains(&"--disallow-temp-dir".to_owned()));
        let edits = args(&request(PermissionMode::AcceptEdits));
        assert!(edits.contains(&"--allow-tool=write".to_owned()));
        assert!(!edits.contains(&"--allow-all".to_owned()));
        let full = args(&request(PermissionMode::Bypass));
        assert!(full.contains(&"--allow-all".to_owned()));
        assert!(!full.contains(&"--disallow-temp-dir".to_owned()));
    }

    #[test]
    fn a_session_is_named_or_resumed_and_never_forked() {
        let new = args(&request(PermissionMode::Default));
        assert!(new.contains(&format!("--session-id={}", Uuid::nil())));
        let resume = args(&RunRequest {
            session: Session::Resume("abc".to_owned()),
            ..request(PermissionMode::Default)
        });
        assert!(resume.contains(&"--resume=abc".to_owned()));
        let fork = RunRequest {
            session: Session::Fork {
                from: "abc".to_owned(),
                new: Uuid::nil(),
            },
            ..request(PermissionMode::Default)
        };
        assert!(CopilotDriver::default().command(&fork).is_err());
    }

    #[test]
    fn the_prompt_is_one_argument_with_the_system_prompt_first() -> anyhow::Result<()> {
        let spec = CopilotDriver::default()
            .command(&RunRequest {
                append_system_prompt: Some("Be terse.".to_owned()),
                add_dirs: vec![PathBuf::from("/extra")],
                ..RunRequest::new("-not a flag", Uuid::nil())
            })
            .map_err(anyhow::Error::msg)?;
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "--prompt=Be terse.\n\n-not a flag");
        assert!(args.contains(&"--add-dir=/extra".to_owned()));
        let effort = RunRequest {
            effort: Some("high".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(CopilotDriver::default().command(&effort).is_err());
        Ok(())
    }

    #[test]
    fn the_ambient_github_tokens_never_reach_the_cli() {
        let keys = CopilotDriver::default().host_env().keys;
        assert!(!keys.contains(&"GH_TOKEN"));
        assert!(!keys.contains(&"GITHUB_TOKEN"));
        assert!(keys.contains(&"COPILOT_GITHUB_TOKEN"));
    }

    #[test]
    fn allowed_commands_are_enforced_by_the_app_never_as_shell_rules() {
        let driver = CopilotDriver::default();
        let caps = driver.capabilities();
        assert!(caps.allowed_commands && caps.permission_prompts);
        for entry in ["gh pr create *", "git tag *", "touch *"] {
            assert_eq!(
                driver.native_allowed_command(entry),
                AllowedCommandForm::Unsupported,
                "{entry}"
            );
            assert_eq!(
                crate::express_allowed_command(&driver, entry),
                AllowedCommandForm::Exact,
                "{entry}"
            );
        }
        let with = RunRequest {
            allowed_commands: vec!["git tag *".to_owned()],
            permission_prompts: true,
            cwd: Some(crate::testing::work_dir()),
            ..RunRequest::new("hi", Uuid::nil())
        };
        let spec = driver.command(&with).expect("a command");
        assert!(
            !spec
                .args
                .iter()
                .any(|arg| arg.to_string_lossy().contains("shell(")),
            "{:?}",
            spec.args
        );
    }

    #[test]
    fn a_run_that_asks_the_app_goes_over_acp_and_full_access_stays_headless() {
        let driver = CopilotDriver::default();
        let with = |permission| RunRequest {
            permission,
            permission_prompts: true,
            cwd: Some(crate::testing::work_dir()),
            model: Some("gpt-5.5".to_owned()),
            session: Session::Resume("s1".to_owned()),
            ..RunRequest::new("hi", Uuid::nil())
        };
        let argv = |request: &RunRequest| -> Vec<String> {
            driver
                .command(request)
                .expect("a command")
                .args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        };
        let supervised = with(PermissionMode::Default);
        assert!(driver.duplex_for(&supervised));
        assert_eq!(driver.stdin_prelude(&supervised), acp::prelude());
        assert_eq!(
            argv(&supervised),
            [
                "--acp",
                "--no-ask-user",
                "--disable-builtin-mcps",
                "--sync-session=off",
                "--disallow-temp-dir",
                "--model=gpt-5.5",
            ]
        );
        let accept = argv(&with(PermissionMode::AcceptEdits));
        assert!(
            accept.contains(&"--allow-tool=write".to_owned()),
            "{accept:?}"
        );
        let full = with(PermissionMode::Bypass);
        assert!(!driver.duplex_for(&full));
        assert!(driver.stdin_prelude(&full).is_empty());
        assert!(argv(&full).contains(&"--resume=s1".to_owned()));
        let unasked = RunRequest {
            permission_prompts: false,
            ..supervised
        };
        assert!(!driver.duplex_for(&unasked));
        assert!(argv(&unasked)[0].starts_with("--prompt="));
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
                        command: "${HOME}/bin/pg-mcp".to_owned(),
                        args: vec!["--price=$5".to_owned()],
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

    #[test]
    fn the_mcp_config_carries_references_only_and_limits_each_server_s_tools() {
        assert_eq!(
            CopilotDriver::mcp_config(&mcp_set()),
            json!({"mcpServers": {
                "github": {
                    "type": "http",
                    "url": "https://api.githubcopilot.com/mcp/",
                    "headers": {"Authorization": "Bearer ${OT_MCP_GITHUB_AUTHORIZATION}"},
                    "tools": ["*"],
                },
                "pg": {
                    "type": "local",
                    "command": "${HOME}/bin/pg-mcp",
                    "args": ["--price=${OT_COPILOT_DOLLAR}5"],
                    "env": {"DATABASE_URI": "${OT_MCP_PG_DATABASE_URI}", "MODE": "ro"},
                    "tools": ["query", "list_schemas"],
                },
            }})
        );
        assert_eq!(
            CopilotDriver::mcp_allow(&mcp_set()),
            ["github", "pg(query)", "pg(list_schemas)"]
        );
    }

    #[test]
    fn a_server_in_a_reserved_namespace_is_passed_under_an_ot_prefix() {
        let mut mcp = mcp_set();
        mcp.included.truncate(1);
        mcp.included[0].name = "browser".parse().expect("slug");
        let config = CopilotDriver::mcp_config(&mcp);
        let servers = config["mcpServers"].as_object().expect("object");
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["ot-browser"]);
        assert_eq!(CopilotDriver::mcp_allow(&mcp), ["ot-browser"]);
        mcp.included[0].allowed_tools = vec!["open".to_owned()];
        assert_eq!(CopilotDriver::mcp_allow(&mcp), ["ot-browser(open)"]);
    }

    #[test]
    fn a_dollar_that_is_not_a_reference_is_written_as_one() {
        assert_eq!(literal("plain"), "plain");
        assert_eq!(literal("${A_1}"), "${A_1}");
        assert_eq!(literal("${A:-x}/y"), "${A:-x}/y");
        let d = "${OT_COPILOT_DOLLAR}";
        assert_eq!(literal("$HOME"), format!("{d}HOME"));
        assert_eq!(literal("$$"), format!("{d}{d}"));
        assert_eq!(literal("${1}"), format!("{d}{{1}}"));
        assert_eq!(literal("a${b"), format!("a{d}{{b"));
        assert_eq!(literal("$${X}"), format!("{d}${{X}}"));
    }

    #[test]
    fn a_run_s_servers_are_one_flag_and_their_rules_in_every_mode() -> anyhow::Result<()> {
        for permission in [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Bypass,
        ] {
            let spec = CopilotDriver::default()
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
            let configs: Vec<&String> = args
                .iter()
                .filter(|a| a.starts_with("--additional-mcp-config="))
                .collect();
            assert_eq!(configs.len(), 1, "{permission:?}");
            let config: Value =
                serde_json::from_str(configs[0].trim_start_matches("--additional-mcp-config="))?;
            assert_eq!(config, CopilotDriver::mcp_config(&mcp_set()));
            for rule in ["github", "pg(query)", "pg(list_schemas)"] {
                assert!(args.contains(&format!("--allow-tool={rule}")), "{rule}");
            }
            for leaked in ["mcp/x/header", "mcp/y/env", "secret_ref"] {
                assert!(!args.iter().any(|a| a.contains(leaked)), "{leaked}");
            }
            assert!(
                spec.env
                    .contains(&(OsString::from(DOLLAR_VAR), OsString::from("$")))
            );
        }
        Ok(())
    }

    #[test]
    fn no_included_server_adds_no_flag() {
        for mcp in [None, Some(McpResolution::default())] {
            let args = args(&RunRequest {
                mcp,
                ..request(PermissionMode::Default)
            });
            assert!(
                !args
                    .iter()
                    .any(|a| a.starts_with("--additional-mcp-config"))
            );
            assert!(!args.iter().any(|a| a.starts_with("--allow-tool")));
        }
    }

    #[test]
    fn a_rate_limit_is_a_usage_limit() {
        let error = r#"{"type":"session.error","data":{"errorType":"rate_limit","message":"You've hit your weekly rate limit. Your limit resets in 3 days."}}"#;
        let end = r#"{"type":"result","sessionId":"s","exitCode":1}"#;
        assert_usage_limited(&mut CopilotDecoder::default(), &[error, end]);
    }

    /// Copilot 1.0.129 compacts and retries by itself; once that gives up, `session.error` says so,
    /// in the texts its `runtime.node` holds, and may be categorised `context_limit`.
    #[test]
    fn a_context_copilot_could_not_shrink_is_an_overflow() {
        let end = r#"{"type":"result","sessionId":"s","exitCode":1}"#;
        for (kind, text) in [
            (
                "context_limit",
                "The request still exceeds the model's context limit after automatic recovery",
            ),
            (
                "query",
                "Execution failed: Automatic compaction has not reduced the request below the model's context limit",
            ),
            (
                "query",
                "Execution failed: Request exceeds the model's prompt budget after reserving output",
            ),
            // The category alone is enough, whatever the wording.
            ("context_limit", "Execution failed: something new"),
        ] {
            let error = serde_json::json!({"type": "session.error", "data": {"errorType": kind, "message": text}})
                .to_string();
            let message = assert_context_overflow(&mut CopilotDecoder::default(), &[&error, end]);
            assert_eq!(message, text);
        }
    }

    #[test]
    fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
        let end = r#"{"type":"result","sessionId":"s","exitCode":1}"#;
        for (kind, text) in [
            (
                "rate_limit",
                "You've hit your weekly rate limit. Your limit resets in 3 days.",
            ),
            ("rate_limit", "Rate limit hit. Switch to the auto model?"),
            (
                "query",
                "Execution failed: Connection to the API or proxy was refused (ECONNREFUSED).",
            ),
            (
                "query",
                "Execution failed: Model \"not-a-real-model\" is not available.",
            ),
        ] {
            let error = serde_json::json!({"type": "session.error", "data": {"errorType": kind, "message": text}})
                .to_string();
            assert_not_context_overflow(&mut CopilotDecoder::default(), &[&error, end]);
        }
    }

    #[test]
    fn a_denied_tool_is_a_permission_denial() {
        let mut decoder = CopilotDecoder::default();
        let start = r#"{"type":"tool.execution_start","data":{"toolCallId":"c1","toolName":"bash","arguments":{"command":"touch b"}}}"#;
        let done = r#"{"type":"tool.execution_complete","data":{"toolCallId":"c1","success":false,"error":{"message":"Permission denied","code":"denied"}}}"#;
        let events: Vec<_> = [start, done]
            .iter()
            .flat_map(|l| decoder.decode(l))
            .collect();
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::PermissionDenied { tool, .. } if tool == "bash"
        )));
    }

    #[test]
    fn the_run_s_tokens_come_from_the_session_log() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let path = events_path(home.path(), "s1");
        std::fs::create_dir_all(path.parent().unwrap_or(home.path()))?;
        let record = |input: u64, output: u64| {
            format!(
                r#"{{"type":"session.usage_record","data":{{"usage":{{"inputTokens":{input},"outputTokens":{output},"cacheReadTokens":100,"cacheWriteTokens":0,"maxPromptTokens":922000}}}}}}"#
            )
        };
        let log = [
            r#"{"type":"session.start","data":{"sessionId":"s1"}}"#.to_owned(),
            record(9_999, 9),
            r#"{"type":"session.resume","data":{}}"#.to_owned(),
            record(1_000, 10),
            record(1_100, 20),
        ]
        .join("\n");
        std::fs::write(&path, log)?;
        let mut decoder = CopilotDecoder::new(Some(home.path().to_path_buf()));
        let lines = [
            r#"{"type":"session.resume","data":{}}"#,
            r#"{"type":"assistant.message","data":{"content":"heron"}}"#,
            r#"{"type":"result","sessionId":"s1","exitCode":0}"#,
        ];
        let finished = lines
            .iter()
            .flat_map(|l| decoder.decode(l))
            .find_map(|e| match e {
                AgentEvent::Finished {
                    usage,
                    last_call_usage,
                    turns,
                    context_window,
                    result,
                    ..
                } => Some((usage, last_call_usage, turns, context_window, result)),
                _ => None,
            });
        let call = |input, output| TokenUsage {
            input,
            output,
            cache_read: 100,
            cache_creation: 0,
        };
        assert_eq!(
            finished,
            Some((
                Some(TokenUsage {
                    input: 1_900,
                    output: 30,
                    cache_read: 200,
                    cache_creation: 0,
                }),
                Some(call(1_000, 20)),
                Some(2),
                Some(922_000),
                Some("heron".to_owned()),
            ))
        );
        Ok(())
    }

    #[test]
    fn a_session_id_with_a_path_in_it_is_not_read() {
        let decoder = CopilotDecoder::new(Some(PathBuf::from("/home")));
        assert!(decoder.events_file("../../etc").is_none());
        assert!(decoder.events_file("a/b").is_none());
        assert!(decoder.events_file("s1").is_some());
    }
}
