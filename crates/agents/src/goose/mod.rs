//! The Goose driver (`goose run --output-format stream-json`), for Goose 1.53 or later
//! ([`MIN_VERSION`]).
//!
//! Goose bills each provider by its own key or login, set up in Goose itself (`goose configure`):
//! OT passes no provider key (an operator adds one through the passthrough), so there is no account
//! to attribute. It has no command that lists a provider's models, so the ones offered are its own
//! default ([`DEFAULT_MODEL`], no flag) and the one of each provider in its config, read with
//! `goose info --verbose`; any other `<provider>/<model>` works too. Effort is
//! `GOOSE_THINKING_EFFORT`; a resumed session keeps the effort it began with unless its model
//! changes.
//!
//! ## Sessions
//!
//! Goose mints its session ids and never reports them in the stream, but a session has a name, and
//! `--resume --name` finds it. So OT's id is the name (which also stops Goose spending a model
//! call on one), and the decoder takes it from the run's arguments
//! ([`AgentDriver::decoder_for`]). There is no fork outside Goose's interactive mode.
//!
//! The tokens and cost of the `complete` event are the *session's* so far. The driver remembers
//! what each session came to and reports the difference; the first resume after a restart of
//! the daemon has nothing to subtract and so reports neither.
//!
//! ## Access: full only
//!
//! Every run is `GOOSE_MODE=auto`. Goose's asking modes abort a headless run at the first call that
//! needs an answer, and its only tool that reads a file is `shell`, so a run held to the tools that
//! cannot write could not read either. A request for less than full access is refused.
//!
//! There is no run without tools either ([`DriverCapabilities::no_tools`] is false), so Goose writes
//! no background text. Checked against Goose 1.63.0 on 2026-12-11 with a scripted model:
//! `--no-profile` with an empty `EXTENSIONS` still offers `load_skill`, from the always-on `summon`
//! extension, and runs it. It reads only skill files (path traversal and symlinks out of a skill's
//! folder are refused), but it is a tool, and no setting turns it off.
//!
//! ## Extensions and MCP servers
//!
//! A Goose extension is its built-in tools or an MCP server. A run with a server set
//! ([`RunRequest::mcp`]) gets exactly that set and the built-in [`BUILTINS`], as the `EXTENSIONS`
//! variable: Goose reads any config value from the variable of its name first, so the user's own
//! extensions are left out and no file is written. What [`BUILTINS`] leaves out is what outlives
//! or widens a run: the scheduler and the extension manager.
//!
//! Goose saves a session's extensions with it, and a resumed session gets the saved ones, whatever
//! `EXTENSIONS` says then. So each server asks for a variable of its own ([`gate`]) that only a run
//! given that very server sets: Goose does not start an extension whose variable is missing. A
//! server taken away from a thread, or changed, is thereby off from the next turn; one added later
//! joins in the next new thread.
//!
//! An HTTP server's secrets stay `${VAR}` references, which Goose fills in from the run's
//! environment. It fills in none of a stdio server's, so one that has any is started through
//! `sh`, which does ([`shell_line`]).
//!
//! Goose passes its whole environment on, so `EXTENSIONS`, `PLUGINS` and the gates reach every
//! command its `shell` runs and every stdio server (checked with Goose 1.63.0). They hold no
//! secret, only `${VAR}` references to variables the children get anyway, and a `goose` started
//! from the run gets the run's own extensions. A program that reads a variable of either generic
//! name would see Goose's JSON; Goose reads none under another name, so there is no way around it.
//!
//! ## Project files
//!
//! A plugin in the repository's `.agents/plugins` can run hooks the moment Goose starts. They are
//! turned off for the run ([`disabled_plugins`]). `AGENTS.md`, `.goosehints` and skills
//! (`.agents/skills`) are only text and load.

pub mod children;
pub mod events;

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    McpServerSpec, ModelOption, TokenUsage,
};
use regex::Regex;
use serde_json::{Map, Value, json};

use self::events::{Block, Complete, Event, Line, Message, parse_line, tool_call, tool_result};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt,
    UsageLimit,
};

/// The driver's id.
pub const ID: &str = "goose";

/// The `goose` on PATH, or `$OT_GOOSE_BIN`.
pub const BINARY: Binary = Binary {
    name: "goose",
    aliases: &[],
    override_env: "OT_GOOSE_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://goose-docs.ai/docs/getting-started/installation",
        commands: &[
            "brew install block-goose-cli",
            "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
        ],
    },
};

/// The oldest Goose, as (major, minor), the driver runs: the first seen to end a failed headless
/// run as an error rather than as `complete`.
pub const MIN_VERSION: (u64, u64) = (1, 53);

/// The model id that means Goose's own default: no flags.
pub const DEFAULT_MODEL: &str = "default";
/// Goose's thinking efforts, lowest first.
const EFFORTS: &[&str] = &["off", "low", "medium", "high", "max"];
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;

/// The variable Goose reads its extensions from, above its config file.
pub const EXTENSIONS_ENV: &str = "EXTENSIONS";
/// The variable Goose reads which plugins are on from, above its config file.
pub const PLUGINS_ENV: &str = "PLUGINS";
/// The built-in extensions of a run with a server set: files and shell, code analysis, subagents.
pub const BUILTINS: &[&str] = &["developer", "analyze", "summon"];
/// Every built-in extension's name; a server of the same name is renamed.
const RESERVED: &[&str] = &[
    "analyze",
    "apps",
    "chatrecall",
    "code_execution",
    "developer",
    "extensionmanager",
    "scheduler",
    "summarize",
    "summon",
    "todo",
    "tom",
];
/// How Goose answers a call one of the user's own policy hooks refused.
const REFUSAL: &str = "Tool call denied by policy hook";
/// What heads the config in `goose info --verbose`.
const CONFIG_HEADING: &str = "goose Configuration:";

const NAME_FLAG: &str = "--name=";
const RESUME_FLAG: &str = "--resume";

/// A `${VAR}` reference.
#[allow(clippy::expect_used)]
static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").expect("reference pattern"));

/// What a session came to, by its name.
type Totals = Arc<Mutex<HashMap<String, Complete>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Goose, run non-interactively with `goose run`.
#[derive(Clone, Debug)]
pub struct GooseDriver {
    /// The executable: `goose` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
    /// The `<provider>/<model>`s of Goose's config; `None` until it was asked.
    models: Arc<Mutex<Option<Vec<String>>>>,
    totals: Totals,
}

impl Default for GooseDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
            models: Arc::default(),
            totals: Arc::default(),
        }
    }
}

/// The providers configured in `goose info --verbose`'s config, as `<provider>/<model>` (or
/// `<provider>/` when it names no model), sorted; `None` when the output is something else.
#[must_use]
pub fn parse_models(stdout: &str) -> Option<Vec<String>> {
    let mut lines = stdout.lines().skip_while(|l| l.trim() != CONFIG_HEADING);
    lines.next()?;
    let mut top: BTreeMap<&str, &str> = BTreeMap::new();
    let mut providers: BTreeMap<&str, &str> = BTreeMap::new();
    let (mut section, mut provider) = ("", "");
    for line in lines {
        let text = line.trim_start();
        let Some((key, value)) = text.split_once(':') else {
            continue;
        };
        let (key, value) = (unquoted(key), unquoted(value));
        // The config is indented by two, and its maps by two more.
        match (line.len() - text.len(), section) {
            (2, _) => {
                section = key;
                top.insert(key, value);
            }
            (4, "providers") => {
                provider = key;
                providers.insert(key, "");
            }
            (6, "providers") if key == "model" => {
                providers.insert(provider, value);
            }
            _ => {}
        }
    }
    let active = ["active_provider", "GOOSE_PROVIDER"]
        .iter()
        .find_map(|key| top.get(key))
        .copied()
        .filter(|name| !name.is_empty());
    if let Some(active) = active {
        let model = providers.entry(active).or_default();
        if model.is_empty() {
            *model = top.get("GOOSE_MODEL").copied().unwrap_or_default();
        }
    }
    Some(
        providers
            .into_iter()
            .map(|(provider, model)| format!("{provider}/{model}"))
            .collect(),
    )
}

/// A YAML scalar without its quotes.
fn unquoted(text: &str) -> &str {
    let text = text.trim();
    ['"', '\'']
        .iter()
        .find_map(|q| text.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(text)
}

/// The variable a server's extension asks for, set only by a run given this very `spec`: its
/// name, and a fingerprint of all Goose is told of it (FNV-1a, so it is the same after a restart
/// or an update).
#[must_use]
pub fn gate(spec: &McpServerSpec) -> String {
    let text = GooseDriver::server(spec).to_string();
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let name: String = spec
        .name
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("OT_GOOSE_{name}_{hash:016X}")
}

/// `text` as one word of a POSIX shell line that means just that, but for its `${VAR}`
/// references, which the shell fills in.
fn shell_word(text: &str) -> String {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let mut word = String::new();
    let mut end = 0;
    for found in REFERENCE.find_iter(text) {
        word.push_str(&quoted(&text[end..found.start()]));
        word.push_str(&format!("\"{}\"", found.as_str()));
        end = found.end();
    }
    word.push_str(&quoted(&text[end..]));
    word
}

/// The text of a resolved value, a secret as a `${VAR}` reference after its prefix.
pub(crate) fn value_text(value: &McpResolvedValue) -> String {
    match value {
        McpResolvedValue::Plain { value } => value.clone(),
        McpResolvedValue::Secret { var, prefix, .. } => {
            format!("{}${{{var}}}", prefix.as_deref().unwrap_or_default())
        }
    }
}

/// The shell [`shell_line`] is for; `None` on a Windows PC without Git ([`ot_platform::shell`]).
pub(crate) fn line_shell() -> Option<String> {
    let path = crate::search_path::current();
    let shell = ot_platform::shell::sh(path.as_deref()).ok()?;
    Some(shell.to_string_lossy().into_owned())
}

/// The shell line that starts a stdio server whose command, arguments or variables hold `${VAR}`
/// references; `None` for one with none.
#[must_use]
pub fn shell_line(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, McpResolvedValue>,
) -> Option<String> {
    let env: Vec<(&String, String)> = env.iter().map(|(k, v)| (k, value_text(v))).collect();
    let texts = std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .chain(env.iter().map(|(_, text)| text.as_str()));
    if !texts.clone().any(|text| REFERENCE.is_match(text)) {
        return None;
    }
    let mut line = String::new();
    for (name, text) in &env {
        line.push_str(&format!("export {name}={}; ", shell_word(text)));
    }
    line.push_str("exec");
    for word in std::iter::once(command).chain(args.iter().map(String::as_str)) {
        line.push(' ');
        line.push_str(&shell_word(word));
    }
    Some(line)
}

/// The plugins a run in `cwd` must not load, as the value of [`PLUGINS_ENV`]: `None` when the
/// repository has none, else its own and the user's. The user's go with them because Goose takes
/// a plugin the value leaves out for a new one, and writes it into their config as turned on.
/// `user` is the folder Goose keeps the user's `.agents` in.
#[must_use]
pub fn disabled_plugins(cwd: &Path, user: Option<&Path>) -> Option<Value> {
    let children = |root: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(root.join(".agents").join("plugins"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect()
    };
    // Goose names a plugin by its path under its own working directory, links resolved.
    let mut paths =
        children(&ot_platform::files::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()));
    if paths.is_empty() {
        return None;
    }
    paths.extend(children(cwd));
    paths.extend(user.into_iter().flat_map(children));
    let plugins: Map<String, Value> = paths
        .iter()
        .map(|path| {
            (
                path.to_string_lossy().into_owned(),
                json!({"enabled": false}),
            )
        })
        .collect();
    Some(Value::Object(plugins))
}

/// The folder Goose keeps the user's `.agents` in.
fn user_root() -> Option<PathBuf> {
    ["GOOSE_PATH_ROOT", ot_platform::HOME_VAR]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|path| path.is_absolute())
}

impl GooseDriver {
    /// The argument vector for `request`, in the order the recordings carry it. The prompt is
    /// last; values that are free text are joined to their flag, so one that starts with `-` is
    /// not read as another.
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        let mut args: Vec<String> = ["run", "--quiet", "--output-format", "stream-json"]
            .map(str::to_owned)
            .to_vec();
        match &request.session {
            Session::New(id) | Session::Fork { new: id, .. } => {
                args.push(format!("{NAME_FLAG}{id}"));
            }
            Session::Resume(id) => {
                args.extend([RESUME_FLAG.to_owned(), format!("{NAME_FLAG}{id}")]);
            }
        }
        if let Some(model) = request.model.as_ref().filter(|m| *m != DEFAULT_MODEL) {
            match model.split_once('/') {
                Some((provider, model)) => {
                    args.push(format!("--provider={provider}"));
                    if !model.is_empty() {
                        args.push(format!("--model={model}"));
                    }
                }
                None => args.push(format!("--model={model}")),
            }
        }
        if let Some(system) = Self::system_prompt(request) {
            args.push(format!("--system={system}"));
        }
        args.push(format!("--text={}", request.prompt));
        args
    }

    /// The text added to Goose's system prompt: the request's, and the extra directories, which
    /// Goose has no flag for.
    fn system_prompt(request: &RunRequest) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(system) = &request.append_system_prompt {
            parts.push(system.trim_end().to_owned());
        }
        if !request.add_dirs.is_empty() {
            let dirs: Vec<String> = request
                .add_dirs
                .iter()
                .map(|dir| format!("- {}", dir.display()))
                .collect();
            parts.push(format!(
                "You may also read and edit files in these directories, outside your working directory:\n{}",
                dirs.join("\n")
            ));
        }
        parts.retain(|part| !part.is_empty());
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// The servers of `mcp` Goose can be given: it has no way to say that a server has no tool
    /// allowed, so one like that is left out.
    fn servers(mcp: &McpResolution) -> impl Iterator<Item = &McpServerSpec> {
        mcp.included
            .iter()
            .filter(|spec| !spec.allowed_tools.is_empty())
            .filter(|spec| {
                let can = Self::can_start(spec);
                if !can {
                    tracing::warn!(
                        server = spec.name.as_str(),
                        "left an MCP server out of a Goose run: {}",
                        ot_platform::shell::NO_SHELL
                    );
                }
                can
            })
    }

    /// Whether there is a shell for `spec`, when it needs one.
    fn can_start(spec: &McpServerSpec) -> bool {
        match &spec.transport {
            McpResolvedTransport::Stdio { command, args, env } => {
                shell_line(command, args, env).is_none() || line_shell().is_some()
            }
            McpResolvedTransport::Http { .. } => true,
        }
    }

    /// `spec` as a Goose extension, without its [`gate`]. `env_keys` are the variables an HTTP
    /// server's references name: Goose fills in only those.
    fn server(spec: &McpServerSpec) -> Value {
        let mut keys: Vec<String> = Vec::new();
        let texts = |values: &BTreeMap<String, McpResolvedValue>| -> BTreeMap<String, String> {
            values
                .iter()
                .map(|(key, value)| (key.clone(), value_text(value)))
                .collect()
        };
        let mut server = match &spec.transport {
            McpResolvedTransport::Stdio { command, args, env } => {
                match shell_line(command, args, env) {
                    Some(line) => json!({
                        "type": "stdio", "cmd": line_shell(), "args": ["-c", line],
                    }),
                    None => json!({
                        "type": "stdio", "cmd": command, "args": args, "envs": texts(env),
                    }),
                }
            }
            McpResolvedTransport::Http { url, headers } => {
                let headers = texts(headers);
                for text in std::iter::once(url).chain(headers.values()) {
                    keys.extend(REFERENCE.captures_iter(text).map(|c| c[1].to_owned()));
                }
                json!({"type": "streamable_http", "uri": url, "headers": headers})
            }
        };
        let name = spec.name.as_str();
        server["name"] = if RESERVED.contains(&name) {
            json!(format!("ot-{name}"))
        } else {
            json!(name)
        };
        server["enabled"] = json!(true);
        server["env_keys"] = json!(keys);
        if !spec.allowed_tools.iter().any(|tool| tool == "*") {
            server["available_tools"] = json!(spec.allowed_tools);
        }
        server
    }

    /// The value of [`EXTENSIONS_ENV`] for a run with the servers of `mcp`: [`BUILTINS`] and those.
    #[must_use]
    pub fn extensions(mcp: &McpResolution) -> Value {
        let mut extensions: Map<String, Value> = BUILTINS
            .iter()
            .map(|name| {
                (
                    (*name).to_owned(),
                    json!({"enabled": true, "type": "platform", "name": name}),
                )
            })
            .collect();
        for spec in Self::servers(mcp) {
            let mut server = Self::server(spec);
            if let Some(keys) = server["env_keys"].as_array_mut() {
                keys.push(json!(gate(spec)));
            }
            let name = server["name"].as_str().unwrap_or_default().to_owned();
            extensions.insert(name, server);
        }
        Value::Object(extensions)
    }

    /// The run's own variables.
    fn env(request: &RunRequest) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = vec![
            ("GOOSE_MODE".into(), "auto".into()),
            ("GOOSE_DISABLE_SESSION_NAMING".into(), "true".into()),
        ];
        if let Some(effort) = &request.effort {
            env.push(("GOOSE_THINKING_EFFORT".into(), effort.into()));
        }
        if let Some(mcp) = &request.mcp {
            env.push((
                EXTENSIONS_ENV.into(),
                Self::extensions(mcp).to_string().into(),
            ));
            env.extend(Self::servers(mcp).map(|spec| (gate(spec).into(), "1".into())));
        }
        if let Some(plugins) = request
            .cwd
            .as_ref()
            .and_then(|cwd| disabled_plugins(cwd, user_root().as_deref()))
        {
            env.push((PLUGINS_ENV.into(), plugins.to_string().into()));
        }
        env
    }
}

impl AgentDriver for GooseDriver {
    /// No native allow-list is rendered yet (plan 01a2804e: PR2 or the ACP driver adds it).
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Unsupported
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn capabilities(&self) -> DriverCapabilities {
        let mut models = vec![ModelOption {
            id: DEFAULT_MODEL.to_owned(),
            name: "Goose's default".to_owned(),
            is_default: true,
            context_window: None,
            removed: false,
        }];
        let listed = lock(&self.models).clone().unwrap_or_default();
        models.extend(listed.into_iter().filter_map(|id| {
            let (provider, model) = id.split_once('/').filter(|(_, model)| !model.is_empty())?;
            Some(ModelOption {
                name: format!("{model} ({provider})"),
                id,
                is_default: false,
                context_window: None,
                removed: false,
            })
        }));
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Goose".to_owned(),
            models,
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            // Goose's own setting, or the model's.
            default_effort: String::new(),
            access_modes: vec![ChatAccess::FullAccess],
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            // `load_skill` stays on whatever a run says (see the module docs).
            no_tools: false,
            mcp: true,
            images: true,
            native_subagents: true,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    fn models_command(&self) -> &'static [&'static str] {
        &["info", "--verbose"]
    }

    fn models_listed(&self, stdout: &str) {
        if let Some(models) = parse_models(stdout) {
            *lock(&self.models) = Some(models);
        }
    }

    /// Goose's config names no provider, and neither does its environment.
    fn unavailable(&self) -> Option<String> {
        let none = lock(&self.models).as_ref().is_some_and(Vec::is_empty)
            && std::env::var_os("GOOSE_PROVIDER").is_none();
        none.then(|| "Goose has no model to run: set up a provider with `goose configure`".into())
    }

    fn version_gated(&self) -> bool {
        true
    }

    fn unsupported_version(&self, version: &str) -> Option<String> {
        // Another program of the same name, which Homebrew calls just `goose`.
        if version.trim_start().starts_with("goose version:") {
            return Some(
                "the `goose` on PATH is the database migration tool, not the Goose agent: install the agent (brew install block-goose-cli) and set OT_GOOSE_BIN to it"
                    .to_owned(),
            );
        }
        let (major, minor) = MIN_VERSION;
        (crate::pi::version_of(version)? < MIN_VERSION).then(|| {
            format!(
                "Goose {} is too old: OpenThrottle needs Goose {major}.{minor} or later (run `goose update`)",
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

    fn stage_images(
        &self,
        request: &mut RunRequest,
    ) -> Result<Option<crate::driver::StagedImages>, String> {
        crate::driver::StagedImages::stage_request(request)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.clone().with_image_paths();
        if request.permission != PermissionMode::Bypass {
            return Err(
                "Goose runs only with full access: it has no mode that limits a headless run"
                    .to_owned(),
            );
        }
        if matches!(request.session, Session::Fork { .. }) {
            return Err("Goose cannot fork a session non-interactively".to_owned());
        }
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "Goose has no thinking effort {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request)
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env: Self::env(request),
        })
    }

    /// Goose's own settings, and where its config and sessions are; a login is found through
    /// `HOME` and the keychain. Provider keys come only from the operator's passthrough.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"],
            prefixes: &["GOOSE_"],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(GooseDecoder::with_children(children::sessions_db(|name| {
            std::env::var_os(name)
        })))
    }

    fn decoder_for(&self, spec: &CommandSpec) -> Box<dyn Decoder> {
        let name = spec
            .args
            .iter()
            .filter_map(|arg| arg.to_str()?.strip_prefix(NAME_FLAG))
            .next()
            .map(str::to_owned);
        // Goose's own subagents are read from its store, where the run's environment says.
        let db = children::sessions_db(|name| {
            spec.env
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(name))
        });
        Box::new(GooseDecoder {
            name,
            resumed: spec.args.iter().any(|arg| arg == OsStr::new(RESUME_FLAG)),
            totals: Arc::clone(&self.totals),
            ..GooseDecoder::with_children(db)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    Text,
    Thinking,
}

/// Decodes one Goose run.
#[derive(Debug, Default)]
pub struct GooseDecoder {
    /// The session's name; `None` for a run with no session.
    name: Option<String>,
    resumed: bool,
    totals: Totals,
    started: bool,
    finished: bool,
    /// The block being streamed: its message's id, its kind and its text so far.
    open: Option<(Option<String>, Piece, String)>,
    /// The latest assistant text: the answer.
    answer: Option<String>,
    /// The tools called, by call id.
    calls: HashMap<String, String>,
    /// The id of the latest assistant message: one per model call.
    last_call: Option<String>,
    turns: u32,
    /// The latest model call stopped at its output token limit.
    cut_off: bool,
    /// The provider said its credits are spent.
    out_of_credits: bool,
    /// An error block of kind `contextLengthExceeded`: goose 1.64.0's own category for a
    /// conversation too long for the model's context window.
    context_full: bool,
    /// Goose's own subagents, read from its session store ([`children`]).
    children: crate::subagents::Children,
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
            tracing::warn!(%tag, %error, "goose stream-json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether a failed run's `message` says the plan's usage or the credits are spent. A plain rate
/// limit is retried inside Goose and is not one.
fn is_usage_limit(message: &str) -> bool {
    message.to_lowercase().contains("credits exhausted") || crate::pi::is_usage_limit(message)
}

/// How a run ends whose plan or credits are spent. Goose does not say which limit, or until when.
fn spent() -> Outcome {
    Outcome::UsageLimited(UsageLimit {
        window: None,
        resets_at: None,
    })
}

impl GooseDecoder {
    /// A decoder that reports Goose's own subagents from the store at `db` ([`children`]); with
    /// `None`, none.
    #[must_use]
    pub fn with_children(db: Option<PathBuf>) -> Self {
        let source = db.map(|db| {
            Box::new(children::GooseSessions::new(&db)) as Box<dyn crate::subagents::ChildSource>
        });
        Self {
            children: crate::subagents::Children::new(source)
                .every(std::time::Duration::from_secs(2)),
            ..Self::default()
        }
    }

    /// End the block being streamed, if any: its text whole.
    fn flush(&mut self) -> Option<AgentEvent> {
        let (_, piece, text) = self.open.take()?;
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        Some(match piece {
            Piece::Thinking => AgentEvent::Thinking(text.to_owned()),
            Piece::Text => {
                self.answer = Some(text.to_owned());
                AgentEvent::Text(text.to_owned())
            }
        })
    }

    /// Add `text` to the block being streamed, ending it first when it is another's.
    fn stream(&mut self, id: Option<&String>, piece: Piece, text: String) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        match &mut self.open {
            Some((open_id, open_piece, so_far))
                if open_id.as_ref() == id && *open_piece == piece =>
            {
                so_far.push_str(&text);
            }
            _ => {
                events.extend(self.flush());
                self.open = Some((id.cloned(), piece, text.clone()));
            }
        }
        if piece == Piece::Text && !text.is_empty() {
            events.push(AgentEvent::TextDelta(text));
        }
        events
    }

    fn message(&mut self, message: Message) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.started {
            self.started = true;
            if let Some(name) = &self.name {
                events.push(AgentEvent::SessionStarted {
                    session_id: name.clone(),
                    model: message
                        .metadata
                        .inference
                        .map(|i| i.resolved_model.unwrap_or(i.requested_model)),
                });
            }
        }
        if message.role == "assistant" {
            if self.turns == 0 || self.last_call != message.id {
                self.turns += 1;
                self.last_call.clone_from(&message.id);
            }
            self.cut_off = message.metadata.output_token_limit_reached;
        }
        for block in message.content {
            match block {
                Open::Known(Block::Text { text }) if message.role == "assistant" => {
                    events.extend(self.stream(message.id.as_ref(), Piece::Text, text));
                }
                Open::Known(Block::Thinking { thinking }) => {
                    events.extend(self.stream(message.id.as_ref(), Piece::Thinking, thinking));
                }
                block => {
                    events.extend(self.flush());
                    events.extend(self.block(block));
                }
            }
        }
        events
    }

    /// A block that is not streamed text.
    fn block(&mut self, block: Open<Block>) -> Vec<AgentEvent> {
        let block = match block {
            Open::Unknown(raw) => {
                return vec![unknown_or_malformed::<Block>("unknown/content", &raw)];
            }
            Open::Known(block) => block,
        };
        match &block {
            Block::ToolRequest {
                id,
                tool_call: call,
            } => {
                let (name, input) = tool_call(call).unwrap_or(("unknown", call.clone()));
                self.calls.insert(id.clone(), name.to_owned());
                vec![AgentEvent::ToolCall {
                    id: id.clone(),
                    name: name.to_owned(),
                    input,
                }]
            }
            Block::ToolResponse {
                id,
                tool_result: result,
            } => {
                let (output, is_error) = tool_result(result);
                if let Some(child) = children::subagent_id(result) {
                    self.children.want(&child, Some(id.clone()), None, None);
                }
                let denied = is_error && output.contains(REFUSAL);
                let mut events = vec![AgentEvent::ToolResult {
                    id: id.clone(),
                    output: output.clone(),
                    is_error,
                }];
                if denied {
                    events.push(AgentEvent::PermissionDenied {
                        tool: self.calls.get(id).cloned().unwrap_or_default(),
                        message: output,
                    });
                }
                events
            }
            Block::Error { kind, .. } => {
                self.out_of_credits |= kind == "creditsExhausted";
                self.context_full |= kind == "contextLengthExceeded";
                vec![other("error", &block)]
            }
            Block::SystemNotification {
                notification_type, ..
            } => {
                self.out_of_credits |= notification_type == "creditsExhausted";
                vec![other("system_notification", &block)]
            }
            Block::Text { .. } => vec![other("user_text", &block)],
            Block::Thinking { .. } | Block::RedactedThinking => Vec::new(),
        }
    }

    /// The run's own tokens and cost, from the session's `now`.
    fn own(&self, now: Complete) -> (Option<TokenUsage>, Option<f64>) {
        let before = self
            .name
            .as_ref()
            .and_then(|name| lock(&self.totals).insert(name.clone(), now));
        let before = match before {
            Some(before) if self.resumed => before,
            None if self.resumed => return (None, None),
            _ => Complete::default(),
        };
        let less = |now: Option<u64>, before: Option<u64>| {
            now.map(|now| now.saturating_sub(before.unwrap_or(0)))
        };
        let own = Complete {
            input_tokens: less(now.input_tokens, before.input_tokens),
            output_tokens: less(now.output_tokens, before.output_tokens),
            cache_read_input_tokens: less(
                now.cache_read_input_tokens,
                before.cache_read_input_tokens,
            ),
            cache_write_input_tokens: less(
                now.cache_write_input_tokens,
                before.cache_write_input_tokens,
            ),
            cost_usd: now
                .cost_usd
                .map(|cost| (cost - before.cost_usd.unwrap_or(0.0)).max(0.0)),
        };
        (own.usage(), own.cost_usd)
    }

    fn finish(&mut self, outcome: Outcome, complete: Option<Complete>) -> Vec<AgentEvent> {
        let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
        self.finished = true;
        let (usage, cost_usd) = complete.map_or((None, None), |complete| self.own(complete));
        events.push(AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then(|| self.answer.take())
                .flatten(),
            outcome,
            cost_usd,
            turns: (self.turns > 0).then_some(self.turns),
            usage,
            last_call_usage: None,
            context_window: None,
        });
        events
    }

    fn failed(&mut self, message: String) -> Vec<AgentEvent> {
        let outcome = if self.out_of_credits || is_usage_limit(&message) {
            spent()
        } else if self.context_full {
            Outcome::ContextOverflow { message }
        } else {
            crate::driver::error_outcome(message)
        };
        self.finish(outcome, None)
    }

    fn event(&mut self, event: Event, line: &str) -> Vec<AgentEvent> {
        let raw = |kind: &str| {
            vec![other(
                kind,
                serde_json::from_str(line.trim()).unwrap_or(Value::Null),
            )]
        };
        match event {
            Event::Message { message } => self.message(message),
            Event::Notification => raw("notification"),
            Event::Error { .. } | Event::Complete(_) if self.finished => raw("after_finished"),
            Event::Error { error } => self.failed(error),
            Event::Complete(complete) => {
                // Goose ends a run in `error` only when its last message has an error block. Spent
                // credits are a notification instead, so that run ends here. `context_full` is
                // left alone: a run that ends here after one compacted and went on (goose 1.64.0,
                // `headless_run_error`).
                let outcome = if self.out_of_credits {
                    spent()
                } else if self.cut_off {
                    Outcome::Error {
                        message: "the model reached its output token limit".to_owned(),
                    }
                } else {
                    Outcome::Success
                };
                self.finish(outcome, Some(complete))
            }
        }
    }
}

impl Decoder for GooseDecoder {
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

impl GooseDecoder {
    fn decode_line(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            // A run that cannot start says why on stdout, as text, and exits 1.
            Some(Line::Noise(text)) => match text.strip_prefix("error: ") {
                Some(message) if !self.started && !self.finished => self.failed(message.to_owned()),
                _ => vec![other("noise", text)],
            },
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => vec![unknown_or_malformed::<Event>("unknown/event", &raw)],
                Open::Known(event) => self.event(event, line),
            },
        }
    }
}

#[cfg(test)]
mod tests;
