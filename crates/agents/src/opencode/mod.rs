//! The OpenCode driver (`opencode run --standalone --format json`; `opencode acp` for a run that
//! asks the app), for OpenCode 2 or later ([`MIN_MAJOR`]).
//!
//! OpenCode bills each provider by its own key or login, configured in OpenCode itself: OT passes
//! no provider key (an operator adds one through the passthrough), so there is no account to
//! attribute. OpenCode Zen's free models (`opencode/…`) need none, and are what the capabilities
//! list and the recordings use. The CLI mints the session id (`ses_…`, in every event), resumed with
//! `-s <id>` and forked with `-s <id> --fork`. No system-prompt flag (the prompt gets a prefix), and
//! no effort list: `--variant` is model-specific and an unknown one is silently ignored.
//!
//! The access modes are OpenCode permission rules, passed inline in `OPENCODE_CONFIG_CONTENT`
//! (which beats the user's global and project config), so no file is written. Rules are ordered
//! with the last match winning, so a catch-all deny comes before each allowed directory:
//!
//! | Access | Rules | Flag |
//! | --- | --- | --- |
//! | supervised | `edit`, `bash` and `automation_*` denied, `automations` off | |
//! | auto-accept edits | `edit` allowed, `bash` and `automation_*` denied, `automations` off | |
//! | full access | `edit`, `bash` and `automation_*` allowed | `--auto` |
//!
//! A headless run's allowed commands ([`RunRequest::allowed_commands`], plan 01a2804e) turn the
//! denied `bash` into a pattern map: everything denied, each entry allowed, redirections denied
//! again ([`OpencodeDriver::bash_rules`]).
//!
//! ## Over ACP
//!
//! A run that asks the app ([`acp::asks_the_app`]: supervised or auto-accept edits, with
//! [`RunRequest::permission_prompts`]), unless it forks, runs `opencode acp` and goes over ACP
//! ([`crate::acp`]). Its inline config is the headless one with each denied `edit` and `bash`
//! set to `ask` instead ([`OpencodeDriver::acp_rules`]), and the model in it, since `opencode acp`
//! takes no `-m`. Each shell command (and, supervised, each edit) then reaches the app as a
//! permission request, and the app answers one its automation or thread allows, so the automation's
//! allowed commands are not rendered as `bash` patterns there. Measured on 2.4.1 (plan 01a2804e):
//! `session/request_permission` came for `touch` and OpenCode waited 5 s for the answer, an
//! allow ran it and a reject did not; `opencode acp` starts its own private server (`serve
//! --stdio`, which inherits the inline config, as `--standalone` does) that exits with it, even
//! on SIGKILL; a `run` session loads over ACP and an ACP session resumes with `-s`, so a thread
//! may move between the two. ACP has no fork, so a fork stays headless.
//!
//! Automations are denied because one outlives the run: it fires later under OpenCode's
//! background service and the user's own permissions ([`OpencodeDriver::permission_rules`]).
//!
//! Every mode denies `external_directory` except the extra directories of the request, so the
//! working directory plus those is the whole workspace. A denied call ends `error` with "The user
//! has specified a rule which prevents you from using this specific tool call". See [`events`].
//! OpenCode 2's refusal names no allowed directory, so the model would never find an extra one:
//! the driver names them in the prompt's prefix ([`OpencodeDriver::adapt`]).
//!
//! A run's MCP servers ([`RunRequest::mcp`]) are the inline config's `mcp` member, with a
//! permission rule per server so its tools run headless in every access mode: see
//! [`OpencodeDriver::mcp_servers`]. OpenCode merges that member into the servers of the user's
//! own config (2.4.1), so unlike Claude's `--strict-mcp-config` the user's servers stay, and a
//! run's server of the same name replaces theirs.
//!
//! Two things in the command are OpenCode 2's:
//!
//! - `--standalone` gives the run a private server. OpenCode 2 otherwise hands the run to a
//!   background service that outlives it and was configured by whoever started it, so this run's
//!   permission rules (and the `local` driver's provider) would not apply.
//! - There is no `--dir` (OpenCode 2 refuses it): the project folder is the process's working
//!   directory, which OpenCode 2 reads from `PWD`, so the command sets that too ([`OpencodeDriver::env`]).

pub mod children;
pub mod events;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    McpServerSpec, ModelOption, TokenUsage,
};
use serde_json::{Map, Value, json};

use self::events::{ErrorEvent, Event, Line, StepFinish, ToolPart, parse_line};
use crate::acp::{self, AcpDecoder, AcpRun};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    Install, Open, Outcome, PermissionDecision, PermissionMode, RunRequest, Session, SessionIds,
    SystemPrompt, UsageLimit,
};

/// The `opencode` on PATH, or `$OT_OPENCODE_BIN`.
pub const BINARY: Binary = Binary {
    name: "opencode",
    aliases: &[],
    override_env: "OT_OPENCODE_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://opencode.ai/docs/",
        commands: &["brew install opencode", "npm i -g opencode-ai"],
    },
};

/// The oldest OpenCode major version the drivers of this CLI run (plan 7f3bd392 § Decisions):
/// OpenCode 1 takes `--dir` and has no `--standalone`, and is not supported.
pub const MIN_MAJOR: u64 = 2;

/// The major version in a `--version` line (`2.4.1`, `opencode v2.4.1`): the first word that is
/// a version number, with or without a leading `v`.
fn major(version: &str) -> Option<u64> {
    version.split_whitespace().find_map(|word| {
        let number = word.strip_prefix('v').unwrap_or(word);
        let (major, rest) = number.split_once('.')?;
        rest.starts_with(|c: char| c.is_ascii_digit())
            .then(|| major.parse().ok())
            .flatten()
    })
}

/// Why an OpenCode that printed `version` cannot run a driver of this CLI: one older than
/// [`MIN_MAJOR`]. `None` for a supported version and for one that cannot be read, which is let
/// through rather than blocking a run on a format change.
#[must_use]
pub fn unsupported_version(version: &str) -> Option<String> {
    let major = major(version)?;
    (major < MIN_MAJOR).then(|| {
        format!(
            "OpenCode {} is too old: OpenThrottle needs OpenCode {MIN_MAJOR} or later (brew upgrade opencode, or npm i -g opencode-ai@latest)",
            version.trim()
        )
    })
}

/// The variable OpenCode reads inline config from, above every config file.
pub const CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// OpenCode Zen's free models (`opencode models`, 2.4.1): they run with no provider key.
/// Any `provider/model` the user has configured is accepted by `-m`; these are what the composer
/// offers.
const MODELS: &[(&str, &str)] = &[
    ("opencode/big-pickle", "Big Pickle"),
    (
        "opencode/deepseek-v4.1-flash-free",
        "DeepSeek V4.1 Flash (free)",
    ),
    ("opencode/mimo-v2.6-flash-free", "MiMo V2.6 Flash (free)"),
    (
        "opencode/nemotron-3.5-super-vl-free",
        "Nemotron 3.5 Super VL (free)",
    ),
];
const DEFAULT_MODEL: &str = "opencode/big-pickle";
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;

/// OpenCode, run non-interactively with `opencode run --format json`.
#[derive(Clone, Debug)]
pub struct OpencodeDriver {
    /// The executable: `opencode` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for OpencodeDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

/// A JSON string literal.
fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

impl OpencodeDriver {
    /// The argument vector for `request` (already adapted: the system prompt is in the prompt), in
    /// the order the recordings carry it. The prompt is last, after `--`. Shared with the `local`
    /// driver, which names its own model ([`crate::local`]).
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        let mut args: Vec<String> = ["run", "--standalone", "--format", "json"]
            .map(str::to_owned)
            .to_vec();
        args.extend(Self::turn_args(request));
        args
    }

    /// `request` as this CLI takes it: the extra directories named for the model, after any
    /// system prompt, and the whole prefix put before the prompt (there is no system-prompt flag).
    #[must_use]
    pub fn adapt(request: &RunRequest) -> RunRequest {
        let mut request = request.clone();
        if !request.add_dirs.is_empty() {
            let dirs: Vec<String> = request
                .add_dirs
                .iter()
                .map(|dir| format!("- {}", dir.to_string_lossy().trim_end_matches('/')))
                .collect();
            let note = format!(
                "You may also read and edit files in these directories, outside your working directory:\n{}",
                dirs.join("\n")
            );
            request.append_system_prompt = Some(match request.append_system_prompt.take() {
                Some(system) if !system.trim().is_empty() => {
                    format!("{}\n\n{note}", system.trim_end())
                }
                _ => note,
            });
        }
        request.adapted(&Self::cli_traits())
    }

    /// The child's own variables: `config` in [`CONFIG_ENV`], and `cwd` as `PWD`. OpenCode 2 takes
    /// its project folder from `PWD`, not from the process's working directory, and a child
    /// inherits the parent's `PWD` whatever directory it starts in.
    #[must_use]
    pub fn env(config: String, cwd: Option<&Path>) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = vec![(CONFIG_ENV.into(), config.into())];
        if let Some(cwd) = cwd {
            env.push(("PWD".into(), cwd.as_os_str().to_owned()));
        }
        env
    }

    /// The arguments that say what to run, whichever way the CLI is started: `--auto` for full
    /// access, the session to resume or fork, the model, and the prompt last, after `--`.
    #[must_use]
    pub fn turn_args(request: &RunRequest) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        if request.permission == PermissionMode::Bypass {
            args.push("--auto".to_owned());
        }
        match &request.session {
            Session::New(_) => {}
            Session::Resume(id) => args.extend(["-s".to_owned(), id.clone()]),
            Session::Fork { from, .. } => {
                args.extend(["-s".to_owned(), from.clone(), "--fork".to_owned()]);
            }
        }
        if let Some(model) = &request.model {
            args.extend(["-m".to_owned(), model.clone()]);
        }
        for image in &request.images {
            args.extend(["-f".to_owned(), image.to_string_lossy().into_owned()]);
        }
        args.extend(["--".to_owned(), request.prompt.clone()]);
        args
    }

    /// The inline config (`OPENCODE_CONFIG_CONTENT`) that pins `permission`, admits exactly
    /// `add_dirs` outside the working directory and adds the run's MCP servers, `mcp`.
    #[must_use]
    pub fn config(
        permission: PermissionMode,
        add_dirs: &[PathBuf],
        mcp: Option<&McpResolution>,
    ) -> String {
        format!(
            "{{{}}}",
            Self::permission_rules(permission, add_dirs, mcp, &[])
        )
    }

    /// The members of the inline config that say what `request` may do:
    /// [`Self::permission_rules`], or every tool denied when it asks for none. OpenCode then
    /// shows the model only `skill`, and refuses a call to it, whatever the user's own config
    /// allows (measured on 2.4.1).
    #[must_use]
    pub fn request_rules(request: &RunRequest) -> String {
        if request.no_tools {
            return "\"permission\":{\"*\":\"deny\"},\"automations\":false".to_owned();
        }
        Self::permission_rules(
            request.permission,
            &request.add_dirs,
            request.mcp.as_ref(),
            &request.allowed_commands,
        )
    }

    /// [`Self::request_rules`] for a run over ACP: each tool the access mode denies (`edit`,
    /// `bash`) is `ask` instead, so OpenCode sends the app a permission request for it, and the
    /// allowed commands are not rendered, since the app answers a request they allow. The model
    /// goes in the config too (`opencode acp` has no `-m`).
    #[must_use]
    pub fn acp_rules(request: &RunRequest) -> String {
        let mut rules = if request.no_tools {
            Self::request_rules(request)
        } else {
            Self::rules(
                request.permission,
                &request.add_dirs,
                request.mcp.as_ref(),
                &[],
                "ask",
            )
        };
        if let Some(model) = &request.model {
            rules.push_str(&format!(",\"model\":{}", quoted(model)));
        }
        rules
    }

    /// Whether `request` runs over ACP: it asks the app ([`acp::asks_the_app`]) and does not
    /// fork, which ACP cannot.
    #[must_use]
    pub fn over_acp(request: &RunRequest) -> bool {
        acp::asks_the_app(request) && !matches!(request.session, Session::Fork { .. })
    }

    /// The `bash` rule when the access mode denies the shell: `"deny"`, or with `allowed` entries
    /// (OT's format, plan 01a2804e) a pattern map, in order since the last match wins: `*` denied,
    /// each entry allowed, then any command holding `>` or `<` denied again.
    ///
    /// OpenCode matches a pattern against each part of a compound command, `*` as any text and a
    /// trailing ` *` also as the bare command, so an entry means what OT's matcher reads, with two
    /// differences measured on 2.4.1: `?` is a wildcard too (such an entry is refused,
    /// [`AgentDriver::native_allowed_command`]), and a redirection is part of the matched text, so
    /// `echo hello *` alone would allow `echo hello > file`. The last two rules take every
    /// redirection out, `2>&1` included, which OT's matcher would allow: narrower, never wider.
    /// An entry holding `?` is left out: the app can take one now that OpenCode asks it over ACP,
    /// but a headless run (a fork) would read the `?` as a wildcard.
    #[must_use]
    pub fn bash_rules(allowed: &[String]) -> String {
        let allowed: Vec<&String> = allowed
            .iter()
            .filter(|entry| !entry.contains('?'))
            .collect();
        if allowed.is_empty() {
            return "\"deny\"".to_owned();
        }
        let mut rules = vec![format!("{}:\"deny\"", quoted("*"))];
        rules.extend(
            allowed
                .iter()
                .map(|entry| format!("{}:\"allow\"", quoted(entry))),
        );
        rules.extend(["*>*", "*<*"].map(|pattern| format!("{}:\"deny\"", quoted(pattern))));
        format!("{{{}}}", rules.join(","))
    }

    /// The access mode's members of the inline config, without the braces around them, so
    /// another driver of the same CLI can put its own members beside them ([`crate::local`]):
    /// `"permission":{…}`, in supervised and accept-edits `"automations":false`, and with `mcp`
    /// its servers as `"mcp":{…}` ([`Self::mcp_servers`]) and their tools' rules
    /// ([`Self::mcp_rules`]) last in `permission`. `allowed_commands` are the shell commands a mode
    /// that denies the shell still allows ([`Self::bash_rules`]); full access allows them all.
    /// Written by hand: rule order matters (the last match wins), and a JSON map would sort the
    /// keys.
    ///
    /// Supervised and accept-edits also deny the automation tools (`automation_*`) and turn
    /// automations off. An automation is saved in OpenCode's data-dir database, outlives the
    /// `--standalone` server and fires later under whichever server opens that database next,
    /// with the user's own permissions: a prompt automation is not checked when it is created, so
    /// it would get a shell command run after the run ends (probed on 2.4.1, plan 4d660f18).
    /// `execute` (Code Mode) and subagents stay allowed: `bash: deny` already takes `shell` out of
    /// both.
    #[must_use]
    pub fn permission_rules(
        permission: PermissionMode,
        add_dirs: &[PathBuf],
        mcp: Option<&McpResolution>,
        allowed_commands: &[String],
    ) -> String {
        Self::rules(permission, add_dirs, mcp, allowed_commands, "deny")
    }

    /// [`Self::permission_rules`], with `refused` the action of each tool the access mode does
    /// not allow (`edit`, `bash`): `deny` headless, `ask` over ACP ([`Self::acp_rules`]). The
    /// automation tools are always denied outside full access.
    fn rules(
        permission: PermissionMode,
        add_dirs: &[PathBuf],
        mcp: Option<&McpResolution>,
        allowed_commands: &[String],
        refused: &str,
    ) -> String {
        let (edit, bash, automation) = match permission {
            PermissionMode::Default => (refused, refused, "deny"),
            PermissionMode::AcceptEdits | PermissionMode::Auto => ("allow", refused, "deny"),
            PermissionMode::Bypass => ("allow", "allow", "allow"),
        };
        let mut dirs = vec![format!("{}:\"deny\"", quoted("*"))];
        for dir in add_dirs {
            let dir = dir.to_string_lossy();
            let dir = dir.trim_end_matches('/');
            dirs.push(format!("{}:\"allow\"", quoted(&format!("{dir}/**"))));
        }
        let servers = mcp.map(|mcp| mcp.included.as_slice()).unwrap_or_default();
        let tools: String = servers
            .iter()
            .flat_map(Self::mcp_rules)
            .map(|(pattern, action)| format!(",{}:\"{action}\"", quoted(&pattern)))
            .collect();
        let bash = if bash == "deny" {
            Self::bash_rules(allowed_commands)
        } else {
            format!("\"{bash}\"")
        };
        let mut rules = format!(
            "\"permission\":{{\"edit\":\"{edit}\",\"bash\":{bash},\"automation_*\":\"{automation}\",\"external_directory\":{{{}}}{tools}}}",
            dirs.join(",")
        );
        if automation == "deny" {
            rules.push_str(",\"automations\":false");
        }
        if let Some(mcp) = mcp {
            rules.push_str(&format!(",\"mcp\":{}", Self::mcp_servers(mcp)));
        }
        rules
    }

    /// The `mcp` member for `mcp`: each server by name, enabled, a stdio one as `local` with the
    /// command and its args in `command` and its variables in `environment`, an HTTP one as
    /// `remote` with `url` and `headers` and OpenCode's own OAuth off (OT signs in, and a headless
    /// run cannot). A secret is `{env:VAR}` after its prefix, which OpenCode substitutes from its
    /// own environment (JSON-escaped; an unset variable is empty), so no value is in the config.
    #[must_use]
    pub fn mcp_servers(mcp: &McpResolution) -> Value {
        let render = |values: &BTreeMap<String, McpResolvedValue>| -> Map<String, Value> {
            values
                .iter()
                .map(|(key, value)| {
                    let text = match value {
                        McpResolvedValue::Plain { value } => value.clone(),
                        McpResolvedValue::Secret { var, prefix, .. } => {
                            format!("{}{{env:{var}}}", prefix.as_deref().unwrap_or_default())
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
                    McpResolvedTransport::Stdio { command, args, env } => {
                        let command: Vec<&String> = std::iter::once(command).chain(args).collect();
                        json!({
                            "type": "local",
                            "command": command,
                            "environment": render(env),
                            "enabled": true,
                        })
                    }
                    McpResolvedTransport::Http { url, headers } => json!({
                        "type": "remote",
                        "url": url,
                        "headers": render(headers),
                        "oauth": false,
                        "enabled": true,
                    }),
                };
                (spec.name.to_string(), server)
            })
            .collect();
        Value::Object(servers)
    }

    /// The permission rules for one server's tools, in order. OpenCode names a tool
    /// `<server>_<tool>`, anything but letters, digits, `_` and `-` in the tool as `_`, and a
    /// server name (a slug) holds no `_`, so `<server>_*` is exactly its tools. `*` allows them
    /// all; otherwise they are denied (OpenCode then never offers them) and each named tool
    /// allowed after, since the last match wins. An allow is explicit even where OpenCode's
    /// default would allow, so a user's own `ask` cannot stall a headless run.
    #[must_use]
    pub fn mcp_rules(spec: &McpServerSpec) -> Vec<(String, &'static str)> {
        let server = spec.name.as_str();
        if spec.allowed_tools.iter().any(|tool| tool == "*") {
            return vec![(format!("{server}_*"), "allow")];
        }
        let mut rules = vec![(format!("{server}_*"), "deny")];
        rules.extend(spec.allowed_tools.iter().map(|tool| {
            let tool: String = tool
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            (format!("{server}_{tool}"), "allow")
        }));
        rules
    }

    /// What a driver of this CLI declares, as `id` and `name` offering `models`: every access
    /// mode, forks, and no effort list.
    #[must_use]
    pub fn capabilities_as(id: &str, name: &str, models: Vec<ModelOption>) -> DriverCapabilities {
        DriverCapabilities {
            id: id.to_owned(),
            name: name.to_owned(),
            models,
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::WITHOUT_AUTO.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: true,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: true,
            mcp: true,
            images: true,
            native_subagents: true,
        }
    }

    /// How the CLI is driven: it mints its own session id and has no system-prompt flag.
    #[must_use]
    pub fn cli_traits() -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            system_prompt: SystemPrompt::PromptPrefix,
            cwd_as_add_dir: false,
            close_stdin: true,
            duplex: false,
        }
    }
}

impl AgentDriver for OpencodeDriver {
    /// The entry itself, as a `bash` pattern ([`OpencodeDriver::bash_rules`]), except one holding
    /// `?`: OpenCode reads it as any one character, and a pattern cannot escape it. Used only by a
    /// run that cannot ask the app; one that can (`permission_prompts`) has every entry `Exact`.
    fn native_allowed_command(&self, entry: &str) -> AllowedCommandForm {
        if entry.contains('?') {
            AllowedCommandForm::Unsupported
        } else {
            AllowedCommandForm::Exact
        }
    }

    fn id(&self) -> &'static str {
        "opencode"
    }

    fn capabilities(&self) -> DriverCapabilities {
        let models = MODELS
            .iter()
            .map(|(id, name)| ModelOption {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                is_default: *id == DEFAULT_MODEL,
                context_window: None,
                removed: false,
            })
            .collect();
        // Allowed commands and permission prompts are this driver's alone: `local` runs the same
        // CLI, but no live test has covered it (plan 01a2804e). Prompts go over ACP (PR3),
        // live-tested on 2.4.1: see the module docs. The app enforces the allowed commands of a
        // run that asks it, and a headless one gets them as `bash` patterns.
        DriverCapabilities {
            permission_prompts: true,
            steer: false,
            allowed_commands: true,
            ..Self::capabilities_as(self.id(), "OpenCode", models)
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    fn version_gated(&self) -> bool {
        true
    }

    fn unsupported_version(&self, version: &str) -> Option<String> {
        unsupported_version(version)
    }

    fn traits(&self) -> DriverTraits {
        Self::cli_traits()
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &Self::adapt(request);
        if let Some(effort) = request.effort.as_deref().filter(|e| !e.is_empty()) {
            return Err(format!(
                "opencode has no effort setting ({effort:?}): its --variant is model-specific"
            ));
        }
        if Self::over_acp(request) {
            AcpRun::from_request(request)?;
            return Ok(CommandSpec {
                program: self.program.clone(),
                args: vec!["acp".into()],
                cwd: request.cwd.clone(),
                env: Self::env(
                    format!("{{{}}}", Self::acp_rules(request)),
                    request.cwd.as_deref(),
                ),
            });
        }
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request)
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env: Self::env(
                format!("{{{}}}", Self::request_rules(request)),
                request.cwd.as_deref(),
            ),
        })
    }

    /// A run that asks the app goes over ACP, unless it forks ([`OpencodeDriver::over_acp`]).
    fn duplex_for(&self, request: &RunRequest) -> bool {
        Self::over_acp(request)
    }

    fn stdin_prelude(&self, request: &RunRequest) -> Vec<String> {
        if Self::over_acp(request) {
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

    /// The model and the access mode are in the inline config ([`OpencodeDriver::acp_rules`]),
    /// so the ACP session sets neither. The prompt is the adapted one, with the extra
    /// directories named in its prefix.
    fn run_decoder(&self, request: &RunRequest, spec: &CommandSpec) -> Box<dyn Decoder> {
        if Self::over_acp(request)
            && let Ok(mut run) = AcpRun::from_request(&Self::adapt(request))
        {
            // OpenCode 2.4.1 lists commands and runs none sent as a prompt, over ACP or `run`
            // (tried 2026-12-21 with a custom command), so none are offered.
            run.commands = false;
            return Box::new(AcpDecoder::new(run).with_subagents(Box::new(children::AcpChildren)));
        }
        self.decoder_for(spec)
    }

    // Provider keys come only from the operator's passthrough: OT names none of its own.

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(OpencodeDecoder::default())
    }

    /// A headless run's decoder reads OpenCode's own subagents with the run's program, folder
    /// and variables ([`children`]).
    fn decoder_for(&self, spec: &CommandSpec) -> Box<dyn Decoder> {
        Box::new(OpencodeDecoder::with_children(Box::new(
            children::Exports {
                program: spec.program.clone(),
                cwd: spec.cwd.clone(),
                env: spec.env.clone(),
            },
        )))
    }
}

/// Decodes one OpenCode run.
#[derive(Debug, Default)]
pub struct OpencodeDecoder {
    finished: bool,
    /// The session id was reported.
    session: bool,
    /// Each text part of the current model call so far, by part id, in order: a part arrives as a
    /// whole snapshot, and each new piece of it is sent as a delta.
    parts: Vec<(String, String)>,
    /// The latest text: the answer.
    answer: Option<String>,
    /// Tool calls whose `ToolCall` was sent.
    opened: HashSet<String>,
    /// Tokens and cost summed over the run's model calls, and the latest call's.
    usage: Option<TokenUsage>,
    last_call_usage: Option<TokenUsage>,
    cost: Option<f64>,
    turns: u32,
    /// OpenCode's own subagents ([`children`]).
    children: crate::subagents::Children,
    /// The run started a subagent in the background (its call's metadata says `running`, or a
    /// `background_wait` came). OpenCode then runs another model call each time one reports
    /// back, after a `stop` (2.4.1), so no `stop` ends the run: the end of its output does.
    background: bool,
    /// A `stop` came after [`Self::background`] was set.
    held: bool,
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
            tracing::warn!(%tag, %error, "opencode json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether a failed call was refused by a permission rule. OpenCode 2.4.1 refuses a shell command a `bash` pattern denies with "Permission denied: shell".
fn is_denial(text: &str) -> bool {
    text.contains("prevents you from using this specific tool call")
        || text.starts_with("Permission denied: ")
}

/// Whether `text` says the provider's plan or credits are spent. OpenCode passes each provider's
/// own wording through (an OpenAI-compatible "exceeded your current quota", Anthropic's usage
/// limit, OpenCode Zen's credits); a plain rate limit is retried inside OpenCode and is not one.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "usage limit",
        "exceeded your current quota",
        "insufficient_quota",
        "insufficient credits",
        "out of credits",
        "credit balance is too low",
        "spend limit",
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

impl OpencodeDecoder {
    /// A decoder that reports OpenCode's own subagents from `source` ([`children`]).
    #[must_use]
    pub fn with_children(source: Box<dyn crate::subagents::ChildSource>) -> Self {
        Self {
            // Each read runs `opencode session export`.
            children: crate::subagents::Children::new(Some(source))
                .every(std::time::Duration::from_secs(3)),
            ..Self::default()
        }
    }

    /// A text snapshot: the new piece as a `TextDelta`.
    fn text(&mut self, id: String, text: String) -> Vec<AgentEvent> {
        let at = match self.parts.iter().position(|(part, _)| *part == id) {
            Some(at) => at,
            None => {
                self.parts.push((id, String::new()));
                self.parts.len() - 1
            }
        };
        let sent = self.parts[at].1.len();
        let new = text
            .get(sent..)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        if new.is_some() {
            self.parts[at].1 = text;
        }
        new.map(AgentEvent::TextDelta).into_iter().collect()
    }

    /// The model call ended: each of its text parts, whole. The last one is the answer.
    fn flush_text(&mut self, events: &mut Vec<AgentEvent>) {
        for (_, text) in std::mem::take(&mut self.parts) {
            let text = text.trim();
            if !text.is_empty() {
                self.answer = Some(text.to_owned());
                events.push(AgentEvent::Text(text.to_owned()));
            }
        }
    }

    fn finished(&mut self, outcome: Outcome) -> AgentEvent {
        self.finished = true;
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

    fn tool(&mut self, part: ToolPart) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        let call = part.call();
        if part.tool == "subagent"
            && part
                .state
                .metadata
                .pointer("/metadata/status")
                .and_then(Value::as_str)
                == Some("running")
        {
            self.background = true;
        }
        if part.tool == "subagent"
            && let Some(child) = part.state.subagent_session()
        {
            let input = |key: &str| {
                part.state
                    .input
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            self.children.want(
                child,
                Some(call.clone()),
                input("description"),
                input("prompt"),
            );
        }
        if self.opened.insert(call.clone()) {
            events.push(AgentEvent::ToolCall {
                id: call.clone(),
                name: part.tool.clone(),
                input: part.state.input.clone(),
            });
        }
        match part.state.status.as_str() {
            "completed" => events.push(AgentEvent::ToolResult {
                id: call.clone(),
                output: part.state.output.unwrap_or_default(),
                is_error: false,
            }),
            "error" => {
                let text = match &part.state.error {
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                    None => "tool error".to_owned(),
                };
                events.push(AgentEvent::ToolResult {
                    id: call,
                    output: text.clone(),
                    is_error: true,
                });
                if is_denial(&text) {
                    events.push(AgentEvent::PermissionDenied {
                        tool: part.tool,
                        message: text,
                    });
                }
            }
            _ => {}
        }
        events
    }

    fn step_finish(&mut self, step: StepFinish, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("step_finish/after_finished", raw)];
        }
        let mut events = Vec::new();
        self.flush_text(&mut events);
        self.turns += 1;
        if let Some(tokens) = &step.tokens {
            let call = TokenUsage::from(tokens);
            self.last_call_usage = Some(call);
            self.usage = Some(self.usage.map_or(call, |sum| add(sum, call)));
        }
        if let Some(cost) = step.cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + cost);
        }
        if matches!(step.reason.as_deref(), Some("stop") | None) && self.background {
            self.children.poll(&mut events);
            self.held = true;
            events.push(other("step_finish/held", raw));
            return events;
        }
        events.push(match step.reason.as_deref() {
            Some("tool-calls") => other("step_finish", raw),
            Some("stop") | None => self.finished(Outcome::Success),
            Some(reason) => self.finished(Outcome::Error {
                message: format!("opencode stopped: {reason}"),
            }),
        });
        events
    }

    fn error(&mut self, error: &ErrorEvent, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("error/after_finished", raw)];
        }
        let message = error.message();
        let outcome = if is_usage_limit(&message) || is_usage_limit(&error.error.to_string()) {
            Outcome::UsageLimited(UsageLimit {
                window: None,
                resets_at: None,
            })
        } else if crate::driver::is_context_overflow(&message)
            || crate::driver::is_context_overflow(&error.error.to_string())
        {
            Outcome::ContextOverflow { message }
        } else {
            Outcome::Error { message }
        };
        vec![self.finished(outcome)]
    }

    fn event(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.session
            && let Some(id) = event.session_id()
        {
            self.session = true;
            events.push(AgentEvent::SessionStarted {
                session_id: id.to_owned(),
                model: None,
            });
        }
        match event {
            Event::StepStart(_) => events.push(other("step_start", raw)),
            Event::Text(text) => {
                let part = text.part;
                events.extend(self.text(part.id.unwrap_or_default(), part.text));
            }
            Event::ToolUse(tool) => events.extend(self.tool(tool.part)),
            Event::StepFinish(step) => events.extend(self.step_finish(step.part, raw)),
            Event::BackgroundWait(wait) => {
                self.background = true;
                for job in wait.jobs.iter().filter(|job| job.kind == "subagent") {
                    self.children.want(&job.id, None, job.title.clone(), None);
                }
                self.children.poll(&mut events);
                events.push(other("background_wait", raw));
            }
            Event::Error(error) => events.extend(self.error(&error, raw)),
        }
        events
    }
}

impl Decoder for OpencodeDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.finished {
            self.children.poll_due(&mut events);
        }
        events.extend(self.decode_line(line));
        events
    }

    /// A run held open for its subagents ([`Self::held`]) ends with its output.
    fn at_end(&mut self) -> Vec<AgentEvent> {
        if !self.held || self.finished {
            return Vec::new();
        }
        let mut events = Vec::new();
        self.children.poll(&mut events);
        self.flush_text(&mut events);
        events.push(self.finished(Outcome::Success));
        events
    }
}

impl OpencodeDecoder {
    fn decode_line(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => vec![unknown_or_malformed::<Event>("unknown/event", &raw)],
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
    use uuid::Uuid;

    use super::*;
    use crate::testing::assert_usage_limited;

    fn request(permission: PermissionMode) -> RunRequest {
        RunRequest {
            permission,
            cwd: Some(crate::testing::work_dir()),
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    #[test]
    fn each_access_mode_is_a_rule_set_and_only_full_access_is_auto() -> anyhow::Result<()> {
        let rules = |p| -> anyhow::Result<Value> {
            Ok(serde_json::from_str(&OpencodeDriver::config(p, &[], None))?)
        };
        let default = rules(PermissionMode::Default)?;
        assert_eq!(default["permission"]["edit"], "deny");
        assert_eq!(default["permission"]["bash"], "deny");
        let edits = rules(PermissionMode::AcceptEdits)?;
        assert_eq!(edits["permission"]["edit"], "allow");
        assert_eq!(edits["permission"]["bash"], "deny");
        assert_eq!(
            rules(PermissionMode::Bypass)?["permission"]["bash"],
            "allow"
        );
        assert!(
            !OpencodeDriver::args(&request(PermissionMode::AcceptEdits))
                .contains(&"--auto".to_owned())
        );
        assert!(
            OpencodeDriver::args(&request(PermissionMode::Bypass)).contains(&"--auto".to_owned())
        );
        Ok(())
    }

    #[test]
    fn allowed_commands_are_allowed_after_the_catch_all_deny_and_before_redirections()
    -> anyhow::Result<()> {
        let allowed = vec!["git log *".to_owned(), "echo \"hi\"".to_owned()];
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits] {
            let request = RunRequest {
                allowed_commands: allowed.clone(),
                ..request(mode)
            };
            let spec = OpencodeDriver::default()
                .command(&request)
                .map_err(anyhow::Error::msg)?;
            let config = spec
                .env
                .iter()
                .find(|(key, _)| key == CONFIG_ENV)
                .map(|(_, value)| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            let json: Value = serde_json::from_str(&config)?;
            assert!(json["permission"]["bash"].is_object(), "{config}");
            // The last match wins, so the order is the contract (a JSON map would sort it).
            assert!(
                config.contains(
                    r#""bash":{"*":"deny","git log *":"allow","echo \"hi\"":"allow","*>*":"deny","*<*":"deny"}"#
                ),
                "{config}"
            );
            assert_eq!(json["permission"]["automation_*"], "deny", "{config}");
        }
        let full = RunRequest {
            allowed_commands: allowed,
            ..request(PermissionMode::Bypass)
        };
        let rules: Value =
            serde_json::from_str(&format!("{{{}}}", OpencodeDriver::request_rules(&full)))?;
        assert_eq!(rules["permission"]["bash"], "allow");
        Ok(())
    }

    #[test]
    fn every_entry_is_exact_since_the_app_enforces_it_and_a_headless_run_drops_a_wildcard() {
        let driver = OpencodeDriver::default();
        let caps = driver.capabilities();
        assert!(caps.allowed_commands && caps.permission_prompts);
        for entry in ["git status", "git log *", "echo [ab]", "ls a?c"] {
            assert_eq!(
                crate::express_allowed_command(&driver, entry),
                AllowedCommandForm::Exact,
                "{entry}"
            );
        }
        // Natively, `?` is OpenCode's wildcard: a headless run (a fork) leaves such an entry out.
        assert_eq!(
            driver.native_allowed_command("ls a?c"),
            AllowedCommandForm::Unsupported
        );
        assert_eq!(
            OpencodeDriver::bash_rules(&["ls a?c".to_owned(), "ls".to_owned()]),
            r#"{"*":"deny","ls":"allow","*>*":"deny","*<*":"deny"}"#
        );
        assert_eq!(
            OpencodeDriver::bash_rules(&["ls a?c".to_owned()]),
            r#""deny""#
        );
        let local = crate::local::LocalDriver::default().capabilities();
        assert!(!local.permission_prompts);
        assert!(
            !crate::local::LocalDriver::default()
                .capabilities()
                .allowed_commands
        );
    }

    #[test]
    fn a_run_that_asks_the_app_goes_over_acp_with_ask_rules_and_the_rest_stay_headless()
    -> anyhow::Result<()> {
        let driver = OpencodeDriver::default();
        let with = |permission, session| RunRequest {
            permission,
            permission_prompts: true,
            session,
            model: Some("opencode/big-pickle".to_owned()),
            allowed_commands: vec!["git log *".to_owned()],
            ..request(permission)
        };
        let config = |spec: &CommandSpec| -> anyhow::Result<Value> {
            let text = spec
                .env
                .iter()
                .find(|(key, _)| key == CONFIG_ENV)
                .map(|(_, value)| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(serde_json::from_str(&text)?)
        };
        let resume = || Session::Resume("ses_1".to_owned());
        let supervised = with(PermissionMode::Default, resume());
        assert!(driver.duplex_for(&supervised));
        assert_eq!(driver.stdin_prelude(&supervised), acp::prelude());
        let spec = driver.command(&supervised).map_err(anyhow::Error::msg)?;
        assert_eq!(spec.args, [OsString::from("acp")]);
        let json = config(&spec)?;
        // The app enforces the allowed commands: OpenCode asks for every shell command.
        assert_eq!(json["permission"]["bash"], "ask", "{json}");
        assert_eq!(json["permission"]["edit"], "ask", "{json}");
        assert_eq!(json["permission"]["automation_*"], "deny", "{json}");
        assert_eq!(json["automations"], false, "{json}");
        assert_eq!(json["permission"]["external_directory"]["*"], "deny");
        assert_eq!(json["model"], "opencode/big-pickle");
        assert!(
            spec.env
                .iter()
                .any(|(key, value)| key == "PWD" && value == ot_platform::abs!("/work"))
        );

        let edits = with(PermissionMode::AcceptEdits, resume());
        let json = config(&driver.command(&edits).map_err(anyhow::Error::msg)?)?;
        assert_eq!(json["permission"]["edit"], "allow", "{json}");
        assert_eq!(json["permission"]["bash"], "ask", "{json}");

        // Full access, a fork (ACP has none) and a run that cannot ask stay headless.
        let fork = Session::Fork {
            from: "ses_1".to_owned(),
            new: Uuid::nil(),
        };
        for headless in [
            with(PermissionMode::Bypass, resume()),
            with(PermissionMode::Default, fork),
            RunRequest {
                permission_prompts: false,
                ..with(PermissionMode::Default, resume())
            },
        ] {
            assert!(!driver.duplex_for(&headless));
            assert!(driver.stdin_prelude(&headless).is_empty());
            let spec = driver.command(&headless).map_err(anyhow::Error::msg)?;
            assert_eq!(spec.args[0], "run");
            assert_ne!(config(&spec)?["permission"]["bash"], "ask");
        }
        Ok(())
    }

    #[test]
    fn a_shell_pattern_refusal_is_a_denial() {
        assert!(is_denial("Permission denied: shell"));
        assert!(!is_denial("command not found"));
    }

    #[test]
    fn only_full_access_lets_the_run_schedule_an_automation() -> anyhow::Result<()> {
        let rules = |p| -> anyhow::Result<Value> {
            Ok(serde_json::from_str(&OpencodeDriver::config(p, &[], None))?)
        };
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits] {
            let config = rules(mode)?;
            assert_eq!(config["permission"]["automation_*"], "deny", "{config}");
            assert_eq!(config["automations"], false, "{config}");
            assert!(config["permission"].get("execute").is_none(), "{config}");
        }
        let full = rules(PermissionMode::Bypass)?;
        assert_eq!(full["permission"]["automation_*"], "allow");
        assert!(full.get("automations").is_none(), "{full}");
        Ok(())
    }

    #[test]
    fn an_extra_directory_is_allowed_after_the_catch_all_deny() {
        let config = OpencodeDriver::config(
            PermissionMode::Default,
            &[PathBuf::from("/a \"b\"/"), PathBuf::from("/c")],
            None,
        );
        let deny = config.find(r#""*":"deny""#).unwrap_or(usize::MAX);
        let allow = config.find(r#""/a \"b\"/**":"allow""#).unwrap_or(0);
        assert!(deny < allow, "{config}");
        assert!(config.contains(r#""/c/**":"allow""#));
        assert!(serde_json::from_str::<Value>(&config).is_ok(), "{config}");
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
                        env: BTreeMap::from([
                            ("OTD_SOCKET".to_owned(), plain("/tmp/otd \"x\".sock")),
                            ("TOKEN".to_owned(), secret("OT_MCP_BROWSER_TOKEN", None)),
                        ]),
                    },
                    allowed_tools: vec!["*".to_owned()],
                },
                McpServerSpec {
                    name: name("git-hub"),
                    transport: McpResolvedTransport::Http {
                        url: "https://api.githubcopilot.com/mcp/".to_owned(),
                        headers: BTreeMap::from([
                            (
                                "Authorization".to_owned(),
                                secret("OT_MCP_GIT_HUB_AUTHORIZATION", Some("Bearer ")),
                            ),
                            ("X-Team".to_owned(), plain("core")),
                        ]),
                    },
                    allowed_tools: vec!["get_issue".to_owned(), "list.prs".to_owned()],
                },
            ],
            skipped: Vec::new(),
        }
    }

    #[test]
    fn an_mcp_set_is_the_mcp_member_carrying_only_references() -> anyhow::Result<()> {
        let set = mcp_set();
        let config: Value = serde_json::from_str(&OpencodeDriver::config(
            PermissionMode::Default,
            &[],
            Some(&set),
        ))?;
        assert_eq!(
            config["mcp"],
            json!({
                "browser": {
                    "type": "local",
                    "command": ["/opt/ot/ot-mcp", "--browser"],
                    "environment": {
                        "OTD_SOCKET": "/tmp/otd \"x\".sock",
                        "TOKEN": "{env:OT_MCP_BROWSER_TOKEN}",
                    },
                    "enabled": true,
                },
                "git-hub": {
                    "type": "remote",
                    "url": "https://api.githubcopilot.com/mcp/",
                    "headers": {
                        "Authorization": "Bearer {env:OT_MCP_GIT_HUB_AUTHORIZATION}",
                        "X-Team": "core",
                    },
                    "oauth": false,
                    "enabled": true,
                },
            })
        );
        // An empty set is an empty member; no set leaves OpenCode's own servers alone.
        let empty = OpencodeDriver::config(
            PermissionMode::Default,
            &[],
            Some(&McpResolution::default()),
        );
        assert!(empty.ends_with(r#","mcp":{}}"#), "{empty}");
        let none = OpencodeDriver::config(PermissionMode::Default, &[], None);
        assert!(!none.contains("\"mcp\""), "{none}");
        Ok(())
    }

    #[test]
    fn every_access_mode_lets_the_included_tools_run_headless() -> anyhow::Result<()> {
        let set = mcp_set();
        for mode in [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Bypass,
        ] {
            let config = OpencodeDriver::config(mode, &[], Some(&set));
            // The server's tools come last in `permission`, a restricted server's catch-all deny
            // before the tools it allows (the last match wins); a tool name's `.` is OpenCode's `_`.
            assert!(
                config.contains(concat!(
                    r#""external_directory":{"*":"deny"},"browser_*":"allow","#,
                    r#""git-hub_*":"deny","git-hub_get_issue":"allow","git-hub_list_prs":"allow"}"#
                )),
                "{mode:?}: {config}"
            );
            let json: Value = serde_json::from_str(&config)?;
            assert_eq!(json["permission"]["browser_*"], "allow");
        }
        Ok(())
    }

    #[test]
    fn the_command_passes_the_runs_servers_in_the_inline_config() -> anyhow::Result<()> {
        let spec = OpencodeDriver::default()
            .command(&RunRequest {
                mcp: Some(mcp_set()),
                ..request(PermissionMode::AcceptEdits)
            })
            .map_err(anyhow::Error::msg)?;
        let config = spec
            .env
            .iter()
            .find(|(name, _)| name == CONFIG_ENV)
            .map(|(_, value)| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        let json: Value = serde_json::from_str(&config)?;
        assert_eq!(json["mcp"]["browser"]["type"], "local");
        assert_eq!(json["permission"]["git-hub_get_issue"], "allow");
        assert!(
            spec.args
                .iter()
                .all(|arg| !arg.to_string_lossy().contains("mcp"))
        );
        assert!(OpencodeDriver::default().capabilities().mcp);
        Ok(())
    }

    #[test]
    fn the_command_carries_the_rules_and_the_prompt_last() -> anyhow::Result<()> {
        let spec = OpencodeDriver::default()
            .command(&RunRequest {
                session: Session::Fork {
                    from: "ses_1".to_owned(),
                    new: Uuid::nil(),
                },
                append_system_prompt: Some("Be terse.".to_owned()),
                ..request(PermissionMode::Default)
            })
            .map_err(anyhow::Error::msg)?;
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "run",
                "--standalone",
                "--format",
                "json",
                "-s",
                "ses_1",
                "--fork",
                "--",
                "Be terse.\n\nhi"
            ]
        );
        assert!(!args.contains(&"--dir".to_owned()));
        assert_eq!(spec.cwd, Some(crate::testing::work_dir()));
        let names: Vec<_> = spec.env.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, [CONFIG_ENV, "PWD"]);
        assert!(
            spec.env
                .iter()
                .any(|(k, v)| k == "PWD" && v == ot_platform::abs!("/work"))
        );
        let effort = RunRequest {
            effort: Some("high".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(OpencodeDriver::default().command(&effort).is_err());
        Ok(())
    }

    #[test]
    fn the_extra_directories_are_named_after_the_system_prompt() {
        let note = "You may also read and edit files in these directories, outside your working directory:\n- /a\n- /c";
        let dirs = vec![PathBuf::from("/a/"), PathBuf::from("/c")];
        let plain = OpencodeDriver::adapt(&RunRequest {
            add_dirs: dirs.clone(),
            ..request(PermissionMode::Default)
        });
        assert_eq!(plain.prompt, format!("{note}\n\nhi"));
        let with_system = OpencodeDriver::adapt(&RunRequest {
            add_dirs: dirs,
            append_system_prompt: Some("Be terse.\n".to_owned()),
            ..request(PermissionMode::Default)
        });
        assert_eq!(with_system.prompt, format!("Be terse.\n\n{note}\n\nhi"));
        assert_eq!(
            OpencodeDriver::adapt(&request(PermissionMode::Default)).prompt,
            "hi"
        );
    }

    #[test]
    fn full_access_on_a_model_is_opencode_2s_argv_and_no_cwd_sets_no_pwd() -> anyhow::Result<()> {
        let spec = OpencodeDriver::default()
            .command(&RunRequest {
                model: Some("opencode/big-pickle".to_owned()),
                cwd: None,
                ..request(PermissionMode::Bypass)
            })
            .map_err(anyhow::Error::msg)?;
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "run",
                "--standalone",
                "--format",
                "json",
                "--auto",
                "-m",
                "opencode/big-pickle",
                "--",
                "hi"
            ]
        );
        assert!(spec.env.iter().all(|(name, _)| name != "PWD"));
        Ok(())
    }

    #[test]
    fn only_opencode_2_or_later_is_supported() {
        let driver = OpencodeDriver::default();
        for let_through in ["2.4.1", "opencode v2.4.1", "v3.0.0-beta.1\n", "unreadable"] {
            assert_eq!(
                driver.unsupported_version(let_through),
                None,
                "{let_through}"
            );
        }
        let reason = driver.unsupported_version("1.19.6").unwrap_or_default();
        assert!(reason.contains("OpenCode 1.19.6 is too old"), "{reason}");
        assert!(reason.contains("OpenCode 2 or later"), "{reason}");
        assert!(driver.unsupported_version("opencode v1.0.0").is_some());
    }

    #[test]
    fn a_spent_quota_is_a_usage_limit() {
        let line = r#"{"type":"error","sessionID":"ses_1","error":{"name":"APIError","data":{"message":"You exceeded your current quota, please check your plan and billing details.","statusCode":429}}}"#;
        assert_usage_limited(&mut OpencodeDecoder::default(), &[line]);
    }

    /// opencode names its own overflow error `ContextOverflowError` (its source); the line is
    /// written by hand, no overflowing run could be recorded.
    #[test]
    fn a_context_overflow_error_is_a_context_overflow() {
        let line = r#"{"type":"error","sessionID":"ses_1","error":{"name":"ContextOverflowError","data":{"message":"Input exceeds context window of this model"}}}"#;
        let events = OpencodeDecoder::default().decode(line);
        assert!(matches!(
            events.last(),
            Some(AgentEvent::Finished {
                outcome: Outcome::ContextOverflow { .. },
                ..
            })
        ));
        let output = r#"{"type":"error","sessionID":"ses_1","error":{"name":"MessageOutputLengthError","data":{}}}"#;
        assert!(!matches!(
            OpencodeDecoder::default().decode(output).last(),
            Some(AgentEvent::Finished {
                outcome: Outcome::ContextOverflow { .. },
                ..
            })
        ));
    }

    #[test]
    fn a_text_snapshot_streams_what_is_new_and_the_step_sends_it_whole() {
        let mut decoder = OpencodeDecoder::default();
        let a = r#"{"type":"text","sessionID":"s","part":{"id":"p1","text":"po"}}"#;
        let b = r#"{"type":"text","sessionID":"s","part":{"id":"p1","text":"pong"}}"#;
        let end = r#"{"type":"step_finish","sessionID":"s","part":{"reason":"stop"}}"#;
        let events: Vec<_> = [a, b, b, end]
            .iter()
            .flat_map(|l| decoder.decode(l))
            .collect();
        let shown: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta(t) => Some(format!("+{t}")),
                AgentEvent::Text(t) => Some(t.clone()),
                AgentEvent::Finished { result, .. } => result.clone().map(|r| format!("={r}")),
                _ => None,
            })
            .collect();
        assert_eq!(shown, ["+po", "+ng", "pong", "=pong"]);
    }
}
