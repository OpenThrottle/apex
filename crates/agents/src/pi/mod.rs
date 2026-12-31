//! The Pi driver (`pi --mode json`), for Pi 1.1 or later ([`MIN_VERSION`]).
//!
//! Pi bills each provider by its own key or login, set up in Pi itself (`pi auth login`): OT passes
//! no provider key (an operator adds one through the passthrough), so there is no account to
//! attribute. Its models are whatever those logins offer, so they are asked for (`pi --list-models`,
//! [`PiModels`]); until then, and first in the list after, the one offered is [`DEFAULT_MODEL`],
//! Pi's own default. Pi takes the session id up front (`--session-id`), resumes with `--session`
//! and forks with `--fork <from> --session-id <new>`. Effort is `--thinking`, which Pi clamps to
//! what the model can do.
//!
//! ## Project files: `--no-approve`, with the skills added back
//!
//! A repository's `.pi/` can hold extensions, which run inside Pi the moment it starts, outside any
//! access mode. So every run passes `--no-approve`: Pi then loads nothing of the repository's
//! `.pi/`. That also leaves out `.agents/skills`, which is only text, so the driver names that
//! folder with `--skill` when the working directory has one. `AGENTS.md` and `CLAUDE.md` load
//! either way, and the user's own extensions and skills (`~/.pi/agent`, `~/.agents/skills`) stay.
//!
//! ## Access modes
//!
//! Pi has no permission system: a tool it has, it runs. So a mode is a list of tools:
//!
//! | Access | Tools |
//! | --- | --- |
//! | supervised | `read`, `grep`, `find`, `ls` |
//! | auto-accept edits | those, and `edit` and `write` inside the run's folders only |
//! | full access | Pi's own selection |
//!
//! A supervised or accept-edits run with allowed commands ([`RunRequest::allowed_commands`], plan
//! 01a2804e) also gets `bash`, and the extension refuses a `bash` call unless OT's own matcher
//! (`ot_automation::command_matches`, ported line for line to the extension) allows its command: every
//! part of a compound command must match an entry, and a substitution or a file redirection never
//! does. So every entry is exact on Pi. The matcher sees the command Pi runs, except for a
//! `commandPrefix` or `shellPath` in the user's own Pi settings, and an extension of the user's that
//! rewrites a call after the driver's. Checked against Pi 1.10.0 on 2026-12-18 (`live_pi`): under
//! `echo hello *`, `ls` and `touch ok.txt`, those ran, and Pi refused `touch` of another file,
//! `&&`, `;`, `$(…)`, a backtick, `> file`, a `VAR=…` prefix, `lsof` and `ls -la`.
//!
//! `--tools` is an allowlist, so a tool from a newer Pi or a user's extension is simply absent.
//! `codemode` and `tool_search`, which Pi turns on by itself for MCP servers and which reach tools
//! outside the list, are excluded by name as well. Pi's `edit` and `write` take any path, so in
//! accept-edits the driver's own extension ([`EXTENSION`]) refuses one outside the working directory
//! and the extra directories, or inside a `.git`. Reading is not confined, in any mode.
//!
//! Checked against Pi 1.10.0 on 2026-12-11 with a scripted model: in accept-edits Pi refused
//! `write` and `edit` to an absolute or `..` path outside, through a symlinked folder or a dangling
//! symlink, into `.git` (by any case or through a symlink), and with `~`, `@` or `file:`; it had
//! no `bash` or `codemode` to call; and it exited when the extension failed to load.
//!
//! ## MCP servers
//!
//! Pi reads servers only from `mcp.json` files, so the same extension registers the run's
//! ([`RunRequest::mcp`]) when it loads. What to register is in [`RUN_ENV`], with secrets as `${VAR}`
//! references Pi fills in. Tools are named `mcp__<server>__<tool>`, declared directly, and one the
//! server spec does not allow is hidden. The user's own `mcp.json` servers stay in full access
//! (there is no strict mode), and one of the same name wins over the run's; in the other modes the
//! tool list leaves them out.

pub mod events;

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    ModelOption, OutputTail, TokenUsage,
};
use serde_json::{Map, Value, json};

use self::events::{Event, Line, Message, ToolEnd, parse_line};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, Steer,
    SystemPrompt, UsageLimit,
};

/// The driver's id.
pub const ID: &str = "pi";

/// The `pi` on PATH, or `$OT_PI_BIN`.
pub const BINARY: Binary = Binary {
    name: "pi",
    aliases: &[],
    override_env: "OT_PI_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://github.com/earendil-works/pi",
        commands: &["npm i -g @earendil-works/pi-coding-agent"],
    },
};

/// The oldest Pi, as (major, minor), the driver runs: 0.99 brought MCP servers to extensions, 1.0.4
/// the tool patterns that keep them in an allowlist.
pub const MIN_VERSION: (u64, u64) = (1, 1);

/// The model id that means Pi's own default: no `--model`.
pub const DEFAULT_MODEL: &str = "default";
/// What `pi --list-models` prints when no provider is logged in.
const NO_MODELS: &str = "No models available";

/// Pi's thinking levels, lowest first.
const EFFORTS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];
/// Pi's own default (`defaultThinkingLevel`).
const DEFAULT_EFFORT: &str = "medium";
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;

/// The tools of a supervised run.
const READ_TOOLS: &str = "read,grep,find,ls";
/// The tools of an auto-accept-edits run.
const EDIT_TOOLS: &str = "read,grep,find,ls,edit,write";
/// The tools that reach others outside an allowlist.
const INDIRECT_TOOLS: &str = "codemode,tool_search";

/// The driver's Pi extension, which a run that needs it loads with `-e`.
pub const EXTENSION: &str = include_str!("extension.mjs");
/// The variable [`EXTENSION`] reads what to do from.
pub const RUN_ENV: &str = "OT_PI_RUN";
/// How the extension's refusals start.
const REFUSAL: &str = "OpenThrottle refused this call:";
/// The folder the skills are in, under the working directory.
const SKILLS_DIR: &str = ".agents/skills";

/// The models Pi last listed; `None` until it was asked.
#[derive(Clone, Debug, Default)]
pub struct PiModels(Arc<Mutex<Option<Vec<ModelOption>>>>);

impl PiModels {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Vec<ModelOption>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The file [`EXTENSION`] is written to, in an owner-only directory of its own with a random name:
/// Pi runs the file, so nobody else may be able to put one there. Made when first needed, again if
/// a temp sweep took it, and removed with the driver.
#[derive(Clone, Debug, Default)]
struct ExtensionFile(Arc<Mutex<Option<tempfile::TempDir>>>);

impl ExtensionFile {
    fn path(&self) -> std::io::Result<PathBuf> {
        let mut dir = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(dir) = dir.as_ref() {
            let path = dir.path().join("openthrottle.mjs");
            if path.is_file() {
                return Ok(path);
            }
        }
        let fresh = tempfile::Builder::new().prefix("ot-pi-").tempdir()?;
        let path = fresh.path().join("openthrottle.mjs");
        std::fs::write(&path, EXTENSION)?;
        *dir = Some(fresh);
        Ok(path)
    }
}

/// Pi, run non-interactively with `pi --mode json`.
#[derive(Clone, Debug)]
pub struct PiDriver {
    /// The executable: `pi` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
    models: PiModels,
    extension: ExtensionFile,
}

impl Default for PiDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
            models: PiModels::default(),
            extension: ExtensionFile::default(),
        }
    }
}

/// The (major, minor) version in a `--version` line (`1.9.1`).
pub(crate) fn version_of(line: &str) -> Option<(u64, u64)> {
    line.split_whitespace().find_map(|word| {
        let mut numbers = word.strip_prefix('v').unwrap_or(word).split('.');
        Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
    })
}

/// A token count as `pi --list-models` prints it: `32.8K`, `1M`, `512`.
fn token_count(text: &str) -> Option<u64> {
    let (number, unit) = match text.strip_suffix('K') {
        Some(number) => (number, 1_000),
        None => match text.strip_suffix('M') {
            Some(number) => (number, 1_000_000),
            None => (text, 1),
        },
    };
    let (whole, tenths) = number.split_once('.').unwrap_or((number, "0"));
    let whole: u64 = whole.parse().ok()?;
    let tenths: u64 = tenths.parse().ok().filter(|t| *t < 10)?;
    whole
        .checked_mul(unit)?
        .checked_add(tenths * unit / 10)
        .filter(|count| *count > 0)
}

/// The models in `pi --list-models`' table; `None` when it is not one, empty when Pi says it has
/// none.
#[must_use]
pub fn parse_models(stdout: &str) -> Option<Vec<ModelOption>> {
    let mut lines = stdout.lines().skip_while(|line| {
        let mut words = line.split_whitespace();
        (words.next(), words.next()) != (Some("provider"), Some("model"))
    });
    if lines.next().is_none() {
        return stdout.contains(NO_MODELS).then(Vec::new);
    }
    Some(
        lines
            .filter_map(|line| {
                // Columns are two or more spaces apart.
                let mut columns = line.split("  ").map(str::trim).filter(|c| !c.is_empty());
                let (provider, model) = (columns.next()?, columns.next()?);
                Some(ModelOption {
                    id: format!("{provider}/{model}"),
                    name: format!("{model} ({provider})"),
                    is_default: false,
                    context_window: columns.next().and_then(token_count),
                    removed: false,
                })
            })
            .collect(),
    )
}

/// `text` as a value of Pi's MCP config that means just that: `$` starts a reference there, and a
/// leading `!` runs a command.
fn literal(text: &str) -> String {
    let text = text.replace('$', "$$");
    match text.strip_prefix('!') {
        Some(rest) => format!("$!{rest}"),
        None => text,
    }
}

impl PiDriver {
    /// The argument vector for `request`, in the order the recordings carry it; `extension` is
    /// where [`EXTENSION`] is, when the run loads it. The prompt is last, after `--`.
    #[must_use]
    pub fn args(request: &RunRequest, extension: Option<&Path>) -> Vec<String> {
        let mode = if request.steerable { "rpc" } else { "json" };
        let mut args: Vec<String> = ["--mode", mode, "--no-approve"].map(str::to_owned).to_vec();
        match &request.session {
            Session::New(id) => args.extend(["--session-id".to_owned(), id.to_string()]),
            // Not `--session-id`, which starts an empty session when there is none of that id.
            Session::Resume(id) => args.extend(["--session".to_owned(), id.clone()]),
            Session::Fork { from, new } => args.extend([
                "--fork".to_owned(),
                from.clone(),
                "--session-id".to_owned(),
                new.to_string(),
            ]),
        }
        if request.no_tools {
            args.extend(["--no-tools", "--no-mcp", "--no-skills"].map(str::to_owned));
        } else {
            args.extend(Self::tool_args(request));
            if let Some(skills) = request.cwd.as_ref().map(|cwd| cwd.join(SKILLS_DIR))
                && skills.is_dir()
            {
                args.extend(["--skill".to_owned(), skills.to_string_lossy().into_owned()]);
            }
        }
        if let Some(extension) = extension {
            args.extend([
                "--extension".to_owned(),
                extension.to_string_lossy().into_owned(),
            ]);
        }
        if let Some(model) = request.model.as_ref().filter(|m| *m != DEFAULT_MODEL) {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["--thinking".to_owned(), effort.clone()]);
        }
        if let Some(system) = Self::system_prompt(request) {
            args.extend(["--append-system-prompt".to_owned(), system]);
        }
        // RPC mode takes the prompt and its images on stdin.
        if request.steerable {
            return args;
        }
        // `--` does not stop Pi reading a prompt that starts with `@` as a file to attach.
        let at = if request.prompt.starts_with('@') {
            " "
        } else {
            ""
        };
        args.push("--".to_owned());
        // `@path` attaches the file: a picture goes to a model that takes one.
        args.extend(
            request
                .images
                .iter()
                .map(|image| format!("@{}", image.display())),
        );
        args.push(format!("{at}{}", request.prompt));
        args
    }

    /// The flags of the request's access mode.
    fn tool_args(request: &RunRequest) -> Vec<String> {
        let tools = match request.permission {
            PermissionMode::Default => READ_TOOLS,
            PermissionMode::AcceptEdits | PermissionMode::Auto => EDIT_TOOLS,
            PermissionMode::Bypass => return Vec::new(),
        };
        let mut tools = tools.to_owned();
        if !request.allowed_commands.is_empty() {
            tools.push_str(",bash");
        }
        for spec in request.mcp.iter().flat_map(|mcp| &mcp.included) {
            let server: String = spec
                .name
                .as_str()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            tools.push_str(&format!(",mcp__{server}__*"));
        }
        ["--tools", &tools, "--exclude-tools", INDIRECT_TOOLS]
            .map(str::to_owned)
            .to_vec()
    }

    /// The text appended to Pi's system prompt: the request's, and the extra directories, which Pi
    /// has no flag for.
    fn system_prompt(request: &RunRequest) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(system) = &request.append_system_prompt {
            parts.push(system.trim_end().to_owned());
        }
        if !request.add_dirs.is_empty() {
            let verb = if request.permission == PermissionMode::Default {
                "read"
            } else {
                "read and edit"
            };
            let dirs: Vec<String> = request
                .add_dirs
                .iter()
                .map(|dir| format!("- {}", dir.display()))
                .collect();
            parts.push(format!(
                "You may also {verb} files in these directories, outside your working directory:\n{}",
                dirs.join("\n")
            ));
        }
        parts.retain(|part| !part.is_empty());
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// What [`EXTENSION`] does in this run ([`RUN_ENV`]); `None` when the run does not need it.
    #[must_use]
    pub fn run_config(request: &RunRequest) -> Option<Value> {
        if request.no_tools {
            return None;
        }
        let mut config = Map::new();
        if let Some(mcp) = request.mcp.as_ref().filter(|mcp| !mcp.included.is_empty()) {
            config.insert("mcpServers".to_owned(), Self::mcp_servers(mcp));
        }
        if matches!(
            request.permission,
            PermissionMode::AcceptEdits | PermissionMode::Auto
        ) {
            config.insert("roots".to_owned(), json!(request.add_dirs));
        }
        if request.permission != PermissionMode::Bypass && !request.allowed_commands.is_empty() {
            config.insert(
                "allowedCommands".to_owned(),
                json!(request.allowed_commands),
            );
        }
        (!config.is_empty()).then_some(Value::Object(config))
    }

    /// `mcp` as entries of Pi's `mcpServers`: a stdio server as `command`, `args`, `env`, an HTTP
    /// one as `url`, `headers`, a secret as `${VAR}` after its prefix, and only the allowed tools
    /// reachable.
    #[must_use]
    pub fn mcp_servers(mcp: &McpResolution) -> Value {
        let render = |values: &BTreeMap<String, McpResolvedValue>| -> Map<String, Value> {
            values
                .iter()
                .map(|(key, value)| {
                    let text = match value {
                        McpResolvedValue::Plain { value } => literal(value),
                        McpResolvedValue::Secret { var, prefix, .. } => {
                            format!(
                                "{}${{{var}}}",
                                literal(prefix.as_deref().unwrap_or_default())
                            )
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
                let mut server = match &spec.transport {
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
                if spec.allowed_tools.iter().any(|tool| tool == "*") {
                    server["exposure"] = json!("direct");
                } else {
                    let tools: Map<String, Value> = spec
                        .allowed_tools
                        .iter()
                        .map(|tool| (tool.clone(), json!("direct")))
                        .collect();
                    server["exposure"] = json!("hidden");
                    server["toolExposure"] = Value::Object(tools);
                }
                (spec.name.to_string(), server)
            })
            .collect();
        Value::Object(servers)
    }
}

impl AgentDriver for PiDriver {
    /// Every entry is exact: the extension checks a `bash` call with OT's own matcher.
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Exact
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn capabilities(&self) -> DriverCapabilities {
        let mut models = vec![ModelOption {
            id: DEFAULT_MODEL.to_owned(),
            name: "Pi's default".to_owned(),
            is_default: true,
            context_window: None,
            removed: false,
        }];
        models.extend(self.models.lock().clone().unwrap_or_default());
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Pi".to_owned(),
            models,
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: DEFAULT_EFFORT.to_owned(),
            access_modes: ChatAccess::WITHOUT_AUTO.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: true,
            permission_prompts: false,
            steer: true,
            native_compact: false,
            allowed_commands: true,
            hide_skills: false,
            no_tools: true,
            mcp: true,
            images: true,
            native_subagents: false,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    fn models_command(&self) -> &'static [&'static str] {
        &["--list-models", "--no-approve"]
    }

    fn models_listed(&self, stdout: &str) {
        if let Some(models) = parse_models(stdout) {
            *self.models.lock() = Some(models);
        }
    }

    /// Pi said it has no model: no provider is logged in.
    fn unavailable(&self) -> Option<String> {
        self.models
            .lock()
            .as_ref()
            .is_some_and(Vec::is_empty)
            .then(|| {
                "Pi has no model to run: sign in to a provider with `pi auth login <provider>`"
                    .to_owned()
            })
    }

    fn version_gated(&self) -> bool {
        true
    }

    fn unsupported_version(&self, version: &str) -> Option<String> {
        let (major, minor) = MIN_VERSION;
        (version_of(version)? < MIN_VERSION).then(|| {
            format!(
                "Pi {} is too old: OpenThrottle needs Pi {major}.{minor} or later (run `pi update`)",
                version.trim()
            )
        })
    }

    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Requested,
            system_prompt: SystemPrompt::Flag,
            cwd_as_add_dir: false,
            close_stdin: true,
            duplex: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "Pi has no thinking level {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        let config = Self::run_config(request);
        let extension = match &config {
            Some(_) => Some(
                self.extension
                    .path()
                    .map_err(|err| format!("could not write Pi's extension: {err}"))?,
            ),
            None => None,
        };
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request, extension.as_deref())
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env: config
                .map(|config| (RUN_ENV.into(), config.to_string().into()))
                .into_iter()
                .collect(),
        })
    }

    /// The extension form: the run loads [`EXTENSION`] (if it did not already) and its
    /// [`RUN_ENV`] gains `guardCommand` and the tools to put to it.
    fn apply_guard(&self, spec: &mut CommandSpec, hook_command: &str) -> Result<(), String> {
        let Some(crate::GuardMechanism::Extension { tools, .. }) =
            crate::driver_guard(ID).map(|guard| guard.mechanism)
        else {
            return Ok(());
        };
        if !spec.args.iter().any(|arg| arg == "--extension") {
            let extension = self
                .extension
                .path()
                .map_err(|err| format!("could not write Pi's extension: {err}"))?;
            // Before `--`, which the prompt follows.
            let at = spec
                .args
                .iter()
                .position(|arg| arg == "--")
                .unwrap_or(spec.args.len());
            spec.args.insert(at, "--extension".into());
            spec.args.insert(at + 1, extension.into_os_string());
        }
        let slot = spec.env.iter().position(|(key, _)| key == RUN_ENV);
        let mut config = slot
            .and_then(|at| serde_json::from_str::<Value>(&spec.env[at].1.to_string_lossy()).ok())
            .unwrap_or_else(|| json!({}));
        config["guardCommand"] = json!(hook_command);
        config["guardTools"] = json!(tools);
        let value = (RUN_ENV.into(), config.to_string().into());
        match slot {
            Some(at) => spec.env[at] = value,
            None => spec.env.push(value),
        }
        Ok(())
    }

    /// Another Pi home; a login is found through `HOME` (`~/.pi/agent`). Provider keys come only
    /// from the operator's passthrough.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &[
                "PI_CODING_AGENT_DIR",
                "PI_CODING_AGENT_SESSION_DIR",
                "PI_PACKAGE_DIR",
            ],
            prefixes: &[],
        }
    }

    fn steers_run(&self, _access: PermissionMode, _unattended: bool) -> bool {
        true
    }

    fn duplex_for(&self, request: &RunRequest) -> bool {
        request.steerable
    }

    fn stdin_prelude(&self, request: &RunRequest) -> Vec<String> {
        if !request.steerable {
            return Vec::new();
        }
        let images: Vec<Value> = request
            .images
            .iter()
            .filter_map(|path| rpc_image(path))
            .collect();
        let mut prompt = json!({"id": "ot-prompt", "type": "prompt", "message": request.prompt});
        if !images.is_empty() {
            prompt["images"] = Value::Array(images);
        }
        vec![
            json!({"id": "ot-state", "type": "get_state"}).to_string(),
            prompt.to_string(),
        ]
    }

    fn run_decoder(&self, request: &RunRequest, spec: &CommandSpec) -> Box<dyn Decoder> {
        if !request.steerable {
            return self.decoder_for(spec);
        }
        Box::new(PiDecoder {
            rpc: true,
            ..PiDecoder::default()
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(PiDecoder::default())
    }
}

/// An image as RPC mode takes it, its type told from its bytes; `None` for one that cannot be
/// read.
fn rpc_image(path: &Path) -> Option<Value> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(%err, image = %path.display(), "could not read an attached image");
            return None;
        }
    };
    Some(json!({
        "type": "image",
        "mimeType": crate::acp::image_mime(&bytes),
        "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
    }))
}

/// Decodes one Pi run.
#[derive(Debug, Default)]
pub struct PiDecoder {
    finished: bool,
    /// The latest assistant text: the answer.
    answer: Option<String>,
    /// How the latest model call ended, when badly: a retry that works clears it.
    failure: Option<Outcome>,
    /// Pi's own word that its compact-and-retry after a full context gave up: its message.
    overflow: Option<String>,
    /// Tokens and cost summed over the run's model calls, and the latest call's.
    usage: Option<TokenUsage>,
    last_call_usage: Option<TokenUsage>,
    cost: Option<f64>,
    turns: u32,
    /// The run is in RPC mode ([`RunRequest::steerable`]): responses and dialogs come too.
    rpc: bool,
    /// Lines to write back: answers to dialogs.
    replies: Vec<String>,
    /// Pi has shown the prompt as a user message, so the next one is a steered one.
    prompted: bool,
    /// The steered messages written and not yet shown to the model, oldest first, which is the
    /// order Pi takes them in.
    steering: VecDeque<String>,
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
            tracing::warn!(%tag, %error, "pi json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether a failed call was refused: by the driver's extension, or for a built-in tool the access
/// mode leaves out (Pi then says there is none).
fn is_denial(tool: &str, text: &str) -> bool {
    text.starts_with(REFUSAL)
        || (["bash", "powershell", "edit", "write"].contains(&tool)
            && text == format!("Tool {tool} not found"))
}

/// Whether `text` says the plan's usage or the credits are spent. Pi passes each provider's own
/// wording through; these are the ones it does not retry itself (`pi-ai`'s `utils/retry.js`, 1.9.1),
/// with Codex's ("You have hit your ChatGPT usage limit") and Anthropic's. A plain rate limit is
/// retried inside Pi and is not one.
pub(crate) fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "usage limit",
        "usage_limit",
        "usagelimiterror",
        "insufficient_quota",
        "exceeded your current quota",
        "quota exceeded",
        "out of budget",
        "insufficient credits",
        "credit balance is too low",
        "monthly google ai ultra allowance reached",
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

impl PiDecoder {
    /// A model call ended: its thinking and text whole, its tokens, and how it went.
    fn assistant(&mut self, message: &Message) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        for (kind, text) in message.blocks() {
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            match kind {
                "thinking" => events.push(AgentEvent::Thinking(text.to_owned())),
                "text" => {
                    self.answer = Some(text.to_owned());
                    events.push(AgentEvent::Text(text.to_owned()));
                }
                _ => {}
            }
        }
        self.turns += 1;
        if let Some(usage) = &message.usage {
            let call = TokenUsage::from(usage);
            self.last_call_usage = Some(call);
            self.usage = Some(self.usage.map_or(call, |sum| add(sum, call)));
            if let Some(cost) = usage.cost {
                self.cost = Some(self.cost.unwrap_or(0.0) + cost.total);
            }
        }
        let message_or = |fallback: &str| {
            message
                .error_message
                .clone()
                .unwrap_or_else(|| fallback.to_owned())
        };
        self.failure = match message.stop_reason.as_deref() {
            Some("error") => {
                let message = message_or("pi: the model call failed");
                Some(if is_usage_limit(&message) {
                    Outcome::UsageLimited(UsageLimit {
                        window: None,
                        resets_at: None,
                    })
                } else {
                    crate::driver::error_outcome(message)
                })
            }
            Some("aborted") => Some(Outcome::Error {
                message: message_or("pi stopped the turn"),
            }),
            Some("length") => Some(Outcome::Error {
                message: "the model reached its output token limit".to_owned(),
            }),
            _ => None,
        };
        events
    }

    fn tool_end(&self, end: ToolEnd) -> Vec<AgentEvent> {
        let text = end.text();
        let mut events = vec![AgentEvent::ToolResult {
            id: end.tool_call_id,
            output: text.clone(),
            is_error: end.is_error,
        }];
        if end.is_error && is_denial(&end.tool_name, &text) {
            events.push(AgentEvent::PermissionDenied {
                tool: end.tool_name,
                message: text,
            });
        }
        events
    }

    fn settled(&mut self, aborted: bool) -> AgentEvent {
        self.finished = true;
        let outcome = match self.failure.take() {
            // Pi judged the context full with its own list of every provider's wording, and its
            // one compact-and-retry did not help: the provider's text stays the message.
            Some(Outcome::Error { message }) if self.overflow.is_some() => {
                Outcome::ContextOverflow { message }
            }
            Some(failure) => failure,
            None if aborted => Outcome::Error {
                message: "pi stopped the turn".to_owned(),
            },
            None => Outcome::Success,
        };
        AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then(|| self.answer.take())
                .flatten(),
            outcome,
            cost_usd: self.cost,
            turns: (self.turns > 0).then_some(self.turns),
            usage: self.usage,
            last_call_usage: self.last_call_usage,
            context_window: None,
        }
    }

    fn event(&mut self, event: Event, line: &str) -> Vec<AgentEvent> {
        let raw = |kind: &str| {
            vec![other(
                kind,
                serde_json::from_str(line.trim()).unwrap_or(Value::Null),
            )]
        };
        match event {
            Event::Session(header) => vec![AgentEvent::SessionStarted {
                session_id: header.id,
                model: None,
            }],
            Event::MessageUpdate(update) => match update.assistant_message_event {
                events::Piece {
                    kind,
                    delta: Some(delta),
                } if kind == "text_delta" => vec![AgentEvent::TextDelta(delta)],
                // Thinking and tool calls arrive whole in `message_end` and `tool_execution_*`.
                _ => Vec::new(),
            },
            Event::MessageEnd(end) if end.message.role == "assistant" => {
                self.assistant(&end.message)
            }
            Event::ToolExecutionStart(start) => vec![AgentEvent::ToolCall {
                id: start.tool_call_id,
                name: start.tool_name,
                input: start.args,
            }],
            // Only the command tool's partial result is output.
            Event::ToolExecutionUpdate(update) if update.tool_name == "bash" => {
                let text = update.text();
                if text.is_empty() {
                    return Vec::new();
                }
                vec![AgentEvent::ToolOutput {
                    id: update.tool_call_id,
                    output: OutputTail::of(&text).text(),
                }]
            }
            Event::ToolExecutionEnd(end) => self.tool_end(end),
            Event::AgentSettled(_) if self.finished => raw("agent_settled/after_finished"),
            Event::AgentSettled(settled) => vec![self.settled(settled.aborted)],
            Event::CompactionStart => raw("compaction_start"),
            Event::CompactionEnd(end) => {
                if end.reason.as_deref() == Some("overflow") && !end.will_retry {
                    self.overflow = end.error_message.filter(|text| !text.trim().is_empty());
                }
                raw("compaction_end")
            }
            Event::AutoRetryStart => raw("auto_retry_start"),
            Event::AutoRetryEnd => raw("auto_retry_end"),
            // The rest only repeat what the events above carry, or mark where one starts; they are
            // long (a whole conversation in `agent_end`), so they are not kept.
            Event::MessageEnd(_)
            | Event::AgentStart
            | Event::AgentEnd
            | Event::TurnStart
            | Event::TurnEnd
            | Event::MessageStart
            | Event::ToolExecutionUpdate(_)
            | Event::QueueUpdate
            | Event::EntryAppended
            | Event::SessionInfoChanged
            | Event::ThinkingLevelChanged
            | Event::SummarizationRetryScheduled
            | Event::SummarizationRetryAttemptStart
            | Event::SummarizationRetryFinished => Vec::new(),
        }
    }
}

impl PiDecoder {
    /// The records RPC mode adds to the event stream, and the user messages that show a steered
    /// message reaching the model; `None` for any other line.
    fn rpc_record(&mut self, line: &str) -> Option<Vec<AgentEvent>> {
        let value: Value = serde_json::from_str(line.trim()).ok()?;
        match value["type"].as_str()? {
            "response" => Some(self.response(&value)),
            "message_start" if value["message"]["role"] == "user" => {
                if !std::mem::replace(&mut self.prompted, true) {
                    return Some(Vec::new());
                }
                Some(
                    self.steering
                        .pop_front()
                        .map(|id| AgentEvent::Steered { id, taken: true })
                        .into_iter()
                        .collect(),
                )
            }
            "extension_ui_request" => {
                // A dialog of an extension of the user's would wait for ever: there is no one
                // to show it to. The other requests (a notice, a status line) need no answer.
                if matches!(
                    value["method"].as_str(),
                    Some("select" | "confirm" | "input" | "editor")
                ) {
                    self.replies.push(
                        json!({
                            "type": "extension_ui_response",
                            "id": value["id"],
                            "cancelled": true,
                        })
                        .to_string(),
                    );
                }
                Some(Vec::new())
            }
            _ => None,
        }
    }

    fn response(&mut self, value: &Value) -> Vec<AgentEvent> {
        let ok = value["success"].as_bool().unwrap_or(false);
        let error = || value["error"].as_str().unwrap_or("no reason given");
        match value["command"].as_str() {
            Some("get_state") => value["data"]["sessionId"]
                .as_str()
                .map(|id| AgentEvent::SessionStarted {
                    session_id: id.to_owned(),
                    model: None,
                })
                .into_iter()
                .collect(),
            Some("prompt") if !ok => {
                self.failure = Some(Outcome::Error {
                    message: format!("pi refused the prompt: {}", error()),
                });
                vec![self.settled(false)]
            }
            // An extension command took it: no run started, so nothing will settle.
            Some("prompt") if value["data"]["disposition"] == "handled" => {
                vec![self.settled(false)]
            }
            Some("steer") if !ok => {
                let id = value["id"].as_str().unwrap_or_default();
                match self.steering.iter().position(|sent| sent == id) {
                    Some(at) => {
                        self.steering.remove(at);
                        vec![AgentEvent::Steered {
                            id: id.to_owned(),
                            taken: false,
                        }]
                    }
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}

impl Decoder for PiDecoder {
    fn replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    fn steer(&mut self, steer: &Steer) -> Option<String> {
        if !self.rpc || !self.prompted || self.finished {
            return None;
        }
        self.steering.push_back(steer.id.clone());
        Some(json!({"id": steer.id, "type": "steer", "message": steer.text}).to_string())
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        if self.rpc
            && let Some(events) = self.rpc_record(line)
        {
            return events;
        }
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => vec![unknown_or_malformed::<Event>("unknown/event", &raw)],
                Open::Known(event) => self.event(event, line),
            },
        }
    }
}

#[cfg(test)]
mod tests;
