//! The Hermes driver (`hermes chat --oneshot --query-file - --format stream-json`), for Hermes 1.0
//! ([`VERSION`]) on macOS, tested on 1.0.2.
//!
//! Hermes bills the provider set up in it (`hermes setup`): OT passes no provider key (an operator
//! adds one through the passthrough), so there is no account to attribute. It is offered with its
//! own default model ([`DEFAULT_MODEL`], no flag); any `<provider>/<model>` works too.
//!
//! ## The skills stay as they are
//!
//! Hermes rewrites the skills it loads. A run is started in a macOS sandbox that makes the skill
//! folders read-only, the repository's and the user's ([`guard`]); without `sandbox-exec` there is
//! no driver. `skill_manage` can still write to the thread's own Hermes home, which nothing else
//! reads. A run can therefore not be given a task that edits skills, nor one that needs a sandbox
//! of its own (`swift build`, unless told `--disable-sandbox`).
//!
//! ## The gateway
//!
//! `hermes chat` runs no agent: it asks the gateway of its Hermes home to, and starts one through
//! launchd if there is none, out of reach of the sandbox and of a cancel. So each thread has a
//! Hermes home of its own under [`ROOT`], and a turn starts that home's gateway itself, in the
//! sandbox and in the run's process group, and stops it at the end (`run.sh`). The version is held
//! to one release line because all of this rests on how that release works.
//!
//! A thread's home has the login and the provider settings of the user's own ([`config`]), and
//! nothing else of it: no plugins, hooks or memory, and its MCP servers only in a run with no set
//! ([`RunRequest::mcp`]). Its `.env` is copied without what could send the run elsewhere
//! ([`dotenv`]). Hermes reads its keys from its home's `.env` alone, and the user's own must not
//! reach a run whole, so the copy cannot be avoided: it is written as a turn starts and removed as
//! it ends ([`AgentDriver::run_ended`]), stopped or not. The thread's whole home is removed with
//! the thread or the plan run it belonged to ([`AgentDriver::forget_session`]); the links in it
//! (the login, the packages) are removed, not what they point to.
//!
//! ## Sessions
//!
//! OT's id is the name of the thread's folder. The one session in it is found by its title, so a
//! turn after one that was stopped has that one's work too. It keeps the model and the effort it
//! began with: Hermes ignores others, so a turn that asks for another model is refused. There is no
//! fork.
//!
//! ## Access: full only
//!
//! A run is `--yolo`: Hermes ends a headless run at the first call that needs an answer. A request
//! for less than full access is refused.
//!
//! ## Allowed commands
//!
//! A run with an automation's allowed commands is the exception (plan 01a2804e, Q13): it is not
//! `--yolo` ([`GATED_ENV`]), and the thread's `config.yaml` lists them as `command_allowlist`
//! ([`allowlist`]) with approvals set to ask a person ([`approvals`]). Hermes asks only for a
//! command that matches one of its dangerous patterns (`git reset --hard`, `chmod 777`,
//! `rm -r`, …), and in a headless run it refuses such a command unless the list allows it; every
//! other command runs as under `--yolo`. So an entry is exact for the commands Hermes gates.
//!
//! Measured on Hermes 1.0.7 (2026-12-18), which matches an entry as the whole command or as an
//! `fnmatch` glob, and never a command with a shell operator, a substitution or a redirection:
//!
//! - An entry `x *` is written as `x` and `x *`, since the glob needs the space.
//! - The first letter is written as a one-letter class (`[g]it log *`). Hermes also reads an
//!   entry as the key of a whole dangerous pattern, and some keys are plain words (`find`,
//!   `kill`, `echo`): an entry `find` would allow every `find -delete`.
//! - An entry holding a glob character or a character Hermes never lets an entry match is
//!   refused for Hermes ([`allowlist_pattern`]).
//! - The default approval mode, `smart`, has a model approve dangerous commands, so a run with
//!   allowed commands asks a person instead, and in a headless run nobody can answer.
//! - In such a run Hermes also refuses `execute_code`, its Python tool, which could otherwise run
//!   what the list refuses. Its other tools (writing files, say) are as under `--yolo`.

pub mod children;
pub mod events;
pub mod guard;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpServerSpec, ModelOption,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use self::events::{Event, Line, RunResult, parse_line, tool_output};
use crate::claude::events::shape_error;
use crate::goose::value_text;
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt,
    UsageLimit,
};

/// The driver's id.
pub const ID: &str = "hermes";

/// The `hermes` on PATH, or `$OT_HERMES_BIN`.
pub const BINARY: Binary = Binary {
    name: "hermes",
    aliases: &[],
    override_env: "OT_HERMES_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://hermes-agent.nousresearch.com/docs/getting-started/installation",
        commands: &["curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash"],
    },
};

/// The Hermes, as (major, minor), the driver runs. Another may start its gateway in another way,
/// and the skills would lose their guard.
pub const VERSION: (u64, u64) = (1, 0);

/// The model id that means Hermes' own default: no flags.
pub const DEFAULT_MODEL: &str = "default";
/// Hermes' `--reasoning` levels, lowest first.
const EFFORTS: &[&str] = &[
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;

/// Where the threads' Hermes homes are, under the home folder.
pub const ROOT: &str = ".openthrottle/hermes";
/// The variable Hermes reads its home folder from: a thread's.
pub const HOME_ENV: &str = "HERMES_HOME";
/// In a thread's home, the model it began with.
const MODEL_FILE: &str = "openthrottle-model";

/// The script of a turn.
pub const SCRIPT: &str = include_str!("run.sh");
/// Set to `1` for a run with allowed commands, which [`SCRIPT`] then starts without `--yolo`.
pub const GATED_ENV: &str = "OT_HERMES_GATED";

/// The sections of the user's `config.yaml` a thread has too: whom to ask, and how.
const SECTIONS: &[&str] = &[
    "_config_version",
    "auxiliary",
    "custom_providers",
    "fallback_model",
    "fallback_providers",
    "model",
    "model_aliases",
    "providers",
];

/// Hermes, run non-interactively.
#[derive(Clone, Debug)]
pub struct HermesDriver {
    /// The executable: `hermes` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
    /// The sandbox launcher; `None` where there is none.
    pub sandbox: Option<PathBuf>,
    /// The user's home folder.
    pub home: Option<PathBuf>,
    /// The user's own Hermes home (`~/.hermes`).
    pub hermes_home: Option<PathBuf>,
    /// The folder of the threads' homes ([`ROOT`]).
    pub root: Option<PathBuf>,
}

impl Default for HermesDriver {
    fn default() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = var("HOME").map(PathBuf::from);
        Self {
            program: BINARY.program(),
            sandbox: Some(PathBuf::from(guard::SANDBOX_EXEC)).filter(|path| path.is_file()),
            hermes_home: var(HOME_ENV)
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(".hermes"))),
            root: home.as_ref().map(|home| home.join(ROOT)),
            home,
        }
    }
}

/// The top-level sections of the YAML map `text` named in `keys`, as they are written.
fn sections(text: &str, keys: &[&str]) -> String {
    let mut kept = String::new();
    let mut keep = false;
    for line in text.lines() {
        match line.chars().next() {
            // A list may start at the margin, under its key.
            None | Some(' ' | '\t' | '-') if !line.starts_with("---") => {}
            Some('#') => continue,
            _ => {
                keep = line
                    .split_once(':')
                    .is_some_and(|(key, _)| keys.contains(&key.trim().trim_matches(['"', '\''])));
            }
        }
        if keep {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

/// The user's `.env` without the settings that are Hermes' own rather than a key for a provider:
/// one could point `hermes chat` at another gateway, or its shell at another machine, where
/// nothing guards the skills.
#[must_use]
pub fn dotenv(text: &str) -> String {
    let mut kept = String::new();
    for line in text.lines() {
        let name = line.trim_start();
        let name = name.strip_prefix("export ").unwrap_or(name).trim_start();
        let name = name.to_ascii_uppercase();
        if !name.starts_with('#') && !name.starts_with("HERMES_") && !name.starts_with("TERMINAL_")
        {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

/// `spec` as Hermes' config names it. Hermes fills in its `${VAR}` references from the run's
/// environment, in every value.
fn server(spec: &McpServerSpec) -> Value {
    let mut server = match &spec.transport {
        McpResolvedTransport::Stdio { command, args, env } => {
            let env: Map<String, Value> = env
                .iter()
                .map(|(key, value)| (key.clone(), value_text(value).into()))
                .collect();
            json!({"command": command, "args": args, "env": env})
        }
        McpResolvedTransport::Http { url, headers } => {
            let headers: Map<String, Value> = headers
                .iter()
                .map(|(key, value)| (key.clone(), value_text(value).into()))
                .collect();
            json!({"url": url, "headers": headers})
        }
    };
    if !spec.allowed_tools.iter().any(|tool| tool == "*") {
        server["tools"] = json!({"include": spec.allowed_tools});
    }
    server
}

/// The MCP servers of a run with the set `mcp`, as Hermes' config names them. One with no tool
/// allowed is left out: Hermes would take an empty list for all of them.
#[must_use]
pub fn mcp_servers(mcp: &McpResolution) -> Value {
    let servers: Map<String, Value> = mcp
        .included
        .iter()
        .filter(|spec| !spec.allowed_tools.is_empty())
        .map(|spec| (spec.name.as_str().to_owned(), server(spec)))
        .collect();
    Value::Object(servers)
}

/// The first characters an entry may start with: [`allowlist_pattern`] writes the first as a
/// one-letter glob class, where `!`, `^` or `]` would mean something else.
fn plain_start(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_' | '~')
}

/// The `command_allowlist` patterns for `entry`, one of an automation's allowed commands in OT's
/// format: the words, with the first letter as a one-letter class so no pattern is also the key
/// of a dangerous pattern, and for `x *` both `x` and `x *`. `None` for an entry Hermes would
/// read otherwise: one holding a glob character (`*`, `?`, `[`, `]`) other than the final ` *`, a
/// character Hermes never lets an allowlisted command hold (an operator, `$`, a parenthesis, a
/// backtick, a redirection or a line break), or one starting with anything but a letter, a digit
/// or one of `./_~`.
#[must_use]
pub fn allowlist_pattern(entry: &str) -> Option<Vec<String>> {
    let (words, any) = match entry.strip_suffix(" *") {
        Some(words) => (words, true),
        None => (entry, false),
    };
    let mut chars = words.chars();
    let first = chars.next().filter(|c| plain_start(*c))?;
    let rest = chars.as_str();
    if words.chars().any(|c| "*?[]\n\r;&|<>`$()".contains(c)) {
        return None;
    }
    let bare = format!("[{first}]{rest}");
    let mut patterns = vec![bare.clone()];
    if any {
        patterns.push(format!("{bare} *"));
    }
    Some(patterns)
}

/// The `command_allowlist` of a run allowed `entries`. An entry Hermes cannot take is left out,
/// which only narrows the run; the automation refuses one when it is saved.
#[must_use]
pub fn allowlist(entries: &[String]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| allowlist_pattern(entry))
        .flatten()
        .collect()
}

/// The `approvals` of a run with allowed commands: a person answers, never a model (`smart`), and
/// a headless run, where nobody can, refuses what the list does not allow.
#[must_use]
pub fn approvals() -> Value {
    json!({
        "mode": "manual",
        "single_query_mode": "deny",
        "cron_mode": "deny",
        "unattended_mode": "deny",
    })
}

/// The `config.yaml` of a thread's home for `request`: [`SECTIONS`] of the user's own `user`, and
/// the run's. `skills` are the folders to load skills from.
#[must_use]
pub fn config(user: &str, request: &RunRequest, skills: &[PathBuf]) -> String {
    let mut text = sections(user, SECTIONS);
    let mut agent = json!({
        // A question would end the run, and nothing runs a job of the thread's home.
        "disabled_toolsets": ["clarify", "cronjob"],
    });
    if let Some(system) = system_prompt(request) {
        agent["system_prompt"] = system.into();
    }
    let mut own = vec![
        ("agent", agent),
        ("curator", json!({"enabled": false})),
        ("gateway", json!({"unmanaged_idle_exit_seconds": 60})),
        (
            "memory",
            json!({"memory_enabled": false, "user_profile_enabled": false}),
        ),
        ("skills", json!({"external_dirs": skills})),
        ("terminal", json!({"backend": "local"})),
    ];
    if !request.allowed_commands.is_empty() {
        own.push(("approvals", approvals()));
        own.push((
            "command_allowlist",
            json!(allowlist(&request.allowed_commands)),
        ));
    }
    match &request.mcp {
        Some(mcp) => own.push(("mcp_servers", mcp_servers(mcp))),
        None => text.push_str(&sections(user, &["mcp_servers"])),
    }
    for (key, value) in own {
        // JSON is YAML.
        text.push_str(&format!("{key}: {value}\n"));
    }
    text
}

/// The text added to Hermes' system prompt: the request's, where to work, and the extra
/// directories, which Hermes has no flag for.
fn system_prompt(request: &RunRequest) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(system) = &request.append_system_prompt {
        parts.push(system.trim_end().to_owned());
    }
    if let Some(cwd) = &request.cwd {
        // Hermes names its own folders too, and has the model keep out of the temp folder, so a
        // small one may take the path of a worktree there for a wrong one.
        parts.push(format!(
            "Your working directory is {}. The files you are asked to read and change are there, \
             wherever that is, and not in a folder of Hermes.",
            cwd.display()
        ));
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

/// Write `text` to `path`, readable by the user alone: it may hold keys.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    // Not through what a run may have left there, a link say.
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// The model `request` names; `None` for Hermes' default.
fn model(request: &RunRequest) -> Option<&str> {
    request
        .model
        .as_deref()
        .filter(|model| *model != DEFAULT_MODEL)
}

impl HermesDriver {
    /// The argument vector for `request`, in the order the recordings carry it: `profile` is the
    /// file with the sandbox's, and [`SCRIPT`] takes what follows it.
    #[must_use]
    pub fn args(&self, request: &RunRequest, profile: &str) -> Vec<String> {
        let mut args: Vec<String> = ["-f", profile, "/bin/sh", "-c", SCRIPT, "openthrottle"]
            .map(str::to_owned)
            .to_vec();
        args.push(self.program.to_string_lossy().into_owned());
        args.push(request.prompt.clone());
        if let Some(model) = model(request) {
            match model.split_once('/') {
                Some((provider, model)) => {
                    args.push(format!("--provider={provider}"));
                    args.push(format!("--model={model}"));
                }
                None => args.push(format!("--model={model}")),
            }
        }
        if let Some(effort) = &request.effort {
            args.push(format!("--reasoning={effort}"));
        }
        args
    }

    /// The folders a run loads skills from, those there are.
    fn skill_dirs(&self, request: &RunRequest) -> Vec<PathBuf> {
        [
            (request.cwd.as_ref(), ".agents/skills"),
            (self.home.as_ref(), ".agents/skills"),
            (self.hermes_home.as_ref(), "skills"),
        ]
        .into_iter()
        .filter_map(|(dir, skills)| Some(dir?.join(skills)))
        .filter(|dir| dir.is_dir())
        .collect()
    }

    /// The thread's folder for `request`, checked against the thread it goes on with.
    fn folder(&self, request: &RunRequest) -> Result<PathBuf, String> {
        let root = self
            .root
            .as_ref()
            .ok_or("Hermes needs a home folder ($HOME) to keep its sessions in")?;
        let id = match &request.session {
            Session::New(id) => return Ok(root.join(id.to_string())),
            // It names a folder, so it must be what OT itself gave out.
            Session::Resume(id) => Uuid::parse_str(id).ok(),
            Session::Fork { .. } => {
                return Err("Hermes cannot fork a session non-interactively".to_owned());
            }
        };
        let folder = id
            .map(|id| root.join(id.to_string()))
            .filter(|folder| folder.is_dir())
            .ok_or("Hermes no longer has this session: start a new one")?;
        if let Ok(began) = std::fs::read_to_string(folder.join(MODEL_FILE))
            && began != model(request).unwrap_or_default()
        {
            return Err(
                "Hermes cannot change the model of a session: start a new one to use another"
                    .to_owned(),
            );
        }
        Ok(folder)
    }

    /// Write the thread's Hermes home at `folder`; returns the run's variables.
    fn prepare(
        &self,
        request: &RunRequest,
        folder: &Path,
    ) -> std::io::Result<Vec<(OsString, OsString)>> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(folder)?;
        let mut env: Vec<(OsString, OsString)> = vec![
            (HOME_ENV.into(), folder.into()),
            // It would download plugins into every thread's home.
            ("HERMES_DISABLE_LAZY_INSTALLS".into(), "1".into()),
            // A gateway elsewhere, which Hermes would use instead.
            ("HERMES_TUI_GATEWAY_URL".into(), "".into()),
        ];
        if !request.allowed_commands.is_empty() {
            env.push((GATED_ENV.into(), "1".into()));
            // Hermes' own switch for `--yolo`.
            env.push(("HERMES_YOLO_MODE".into(), "".into()));
        }
        let read = |name: &str| {
            let path = self.hermes_home.as_ref().map(|home| home.join(name));
            path.and_then(|path| std::fs::read_to_string(path).ok())
                .unwrap_or_default()
        };
        write_private(
            &folder.join("config.yaml"),
            &config(&read("config.yaml"), request, &self.skill_dirs(request)),
        )?;
        write_private(&folder.join(".env"), &dotenv(&read(".env")))?;
        // The user's Hermes skills are read where they are.
        std::fs::write(folder.join(".no-bundled-skills"), "")?;
        if !matches!(request.session, Session::Resume(_)) {
            std::fs::write(folder.join(MODEL_FILE), model(request).unwrap_or_default())?;
        }
        if let Some(home) = &self.hermes_home {
            let tools = home.join("tools");
            // Not as a link: Hermes writes the path it finds its tools by into its launcher.
            if tools.is_dir() {
                env.push(("HERMES_RUNTIME_DIR".into(), tools.into()));
            }
            // The login is shared, not copied: a provider may renew it. The rest is 500 MB of
            // Python packages.
            #[cfg(unix)]
            for name in ["auth.json", "installs"] {
                let (from, to) = (home.join(name), folder.join(name));
                if from.exists() && !to.exists() {
                    if to.is_symlink() {
                        std::fs::remove_file(&to)?;
                    }
                    std::os::unix::fs::symlink(from, to)?;
                }
            }
        }
        Ok(env)
    }
}

impl AgentDriver for HermesDriver {
    /// Exact: Hermes asks only for the commands its dangerous patterns match, and a run with
    /// allowed commands refuses those the list does not allow ([`allowlist_pattern`]).
    fn native_allowed_command(&self, entry: &str) -> AllowedCommandForm {
        match allowlist_pattern(entry) {
            Some(_) => AllowedCommandForm::Exact,
            None => AllowedCommandForm::Unsupported,
        }
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Hermes".to_owned(),
            models: vec![ModelOption {
                id: DEFAULT_MODEL.to_owned(),
                name: "Hermes' default".to_owned(),
                is_default: true,
                context_window: None,
                removed: false,
            }],
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            // The model's own.
            default_effort: String::new(),
            access_modes: vec![ChatAccess::FullAccess],
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: true,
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

    fn unavailable(&self) -> Option<String> {
        if self.sandbox.is_none() {
            return Some(
                "Hermes rewrites skills, and only on macOS can OpenThrottle keep it from yours"
                    .to_owned(),
            );
        }
        let set_up = self
            .hermes_home
            .as_ref()
            .is_some_and(|home| home.join("config.yaml").is_file());
        (!set_up)
            .then(|| "Hermes has no model to run: set up a provider with `hermes setup`".into())
    }

    fn version_gated(&self) -> bool {
        true
    }

    /// Anything but the tested release line, a version with no number among them: the skills
    /// guard depends on how 1.0 lays out its home.
    fn unsupported_version(&self, version: &str) -> Option<String> {
        let (major, minor) = VERSION;
        (crate::pi::version_of(version) != Some(VERSION)).then(|| {
            format!(
                "OpenThrottle runs Hermes {major}.{minor} only, where it can keep Hermes from rewriting your skills: this is {}",
                version.trim()
            )
        })
    }

    fn unreadable_version(&self) -> Option<String> {
        let (major, minor) = VERSION;
        Some(format!(
            "OpenThrottle runs Hermes {major}.{minor} only, where it can keep Hermes from rewriting your skills, and `hermes --version` did not say which version this is"
        ))
    }

    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Requested,
            // Its config, which a later turn can change.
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
        let Some(sandbox) = &self.sandbox else {
            return Err(self.unavailable().unwrap_or_default());
        };
        if request.permission != PermissionMode::Bypass {
            return Err(
                "Hermes runs only with full access: it has no mode that limits a headless run"
                    .to_owned(),
            );
        }
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "Hermes has no reasoning effort {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        let folder = self.folder(request)?;
        let dirs: Vec<&Path> = request
            .cwd
            .iter()
            .chain(&request.add_dirs)
            .map(PathBuf::as_path)
            .collect();
        let guarded = guard::guarded(&dirs, self.home.as_deref(), self.hermes_home.as_deref());
        let profile = guard::profile(&guarded)?;
        let file = folder.join("guard.sb");
        let env = self
            .prepare(request, &folder)
            .and_then(|env| write_private(&file, &profile).map(|()| env))
            .map_err(|err| format!("could not prepare {}: {err}", folder.display()))?;
        let mut args: Vec<OsString> = self
            .args(request, "")
            .into_iter()
            .map(OsString::from)
            .collect();
        // Paths, which need not be UTF-8.
        args[1] = file.into();
        args[6].clone_from(&self.program);
        Ok(CommandSpec {
            program: sandbox.into(),
            args,
            cwd: request.cwd.clone(),
            env,
        })
    }

    /// The copy of the user's `.env` goes with the turn: the next one writes it again.
    fn run_ended(&self, spec: &CommandSpec) {
        let Some(folder) = spec
            .env
            .iter()
            .find(|(name, _)| name == HOME_ENV)
            .map(|(_, f)| f)
        else {
            return;
        };
        let keys = Path::new(folder).join(".env");
        if let Err(err) = std::fs::remove_file(&keys)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%err, path = %keys.display(), "could not remove a Hermes run's keys");
        }
    }

    /// The thread's Hermes home, with its sessions, gateway and skills.
    fn forget_session(&self, session_id: &str) -> std::io::Result<()> {
        crate::driver::remove_session_folder(self.root.as_deref(), session_id)
    }

    /// Its settings are in the thread's home, and keys come only from the operator's passthrough.
    fn host_env(&self) -> HostEnv {
        HostEnv::NONE
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(HermesDecoder::default())
    }

    fn decoder_for(&self, spec: &CommandSpec) -> Box<dyn Decoder> {
        let session = spec
            .env
            .iter()
            .find(|(name, _)| name == HOME_ENV)
            .and_then(|(_, folder)| Path::new(folder).file_name())
            .map(|id| id.to_string_lossy().into_owned());
        // The children are in the thread's own home, which the run's environment names.
        let home = spec
            .env
            .iter()
            .find(|(name, _)| name == HOME_ENV)
            .map(|(_, folder)| PathBuf::from(folder));
        Box::new(HermesDecoder {
            session,
            ..HermesDecoder::with_children(home.as_deref())
        })
    }
}

/// Decodes one Hermes run.
#[derive(Debug, Default)]
pub struct HermesDecoder {
    /// The thread's id.
    session: Option<String>,
    started: bool,
    finished: bool,
    /// The text since the last tool ran, streamed but not yet reported whole.
    text: String,
    /// Some text was reported whole.
    spoke: bool,
    /// Hermes's own subagents, read from its store ([`children`]).
    children: crate::subagents::Children,
    /// Where to look for them: the store, and when this run began (epoch seconds).
    store: Option<(children::HermesSessions, f64)>,
    /// The `delegate_task` call that has not answered yet, the one the children belong to.
    delegating: Option<String>,
}

/// The tool whose call starts Hermes's subagents.
const DELEGATE: &str = "delegate_task";
/// A child that started this long before the run's first line still belongs to it.
const CLOCK_SLACK_SECS: f64 = 2.0;

fn other(kind: &str, raw: impl serde::Serialize) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: serde_json::to_value(raw).unwrap_or(Value::Null),
    }
}

/// How a run that failed with `message` ended ([`crate::pi::is_usage_limit`] has the providers'
/// wordings of a spent allowance).
fn failure(message: String) -> Outcome {
    if crate::pi::is_usage_limit(&message) {
        Outcome::UsageLimited(UsageLimit {
            window: None,
            resets_at: None,
        })
    } else {
        crate::driver::error_outcome(message)
    }
}

impl HermesDecoder {
    /// A decoder that reports Hermes's own subagents from the store in `home` ([`children`]); with
    /// `None`, none.
    #[must_use]
    pub fn with_children(home: Option<&Path>) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        Self::with_children_since(home, now - CLOCK_SLACK_SECS)
    }

    /// [`Self::with_children`], for the subagents that started at or after `since` (epoch seconds).
    #[must_use]
    pub fn with_children_since(home: Option<&Path>, since: f64) -> Self {
        let Some(home) = home else {
            return Self::default();
        };
        let sessions = children::HermesSessions::new(home);
        Self {
            children: crate::subagents::Children::new(Some(Box::new(sessions.clone())))
                .every(std::time::Duration::from_secs(2)),
            store: Some((sessions, since)),
            ..Self::default()
        }
    }

    /// Name the children the store has so far, while a `delegate_task` call is open.
    fn discover(&mut self) {
        let (Some((sessions, since)), Some(call)) = (&self.store, &self.delegating) else {
            return;
        };
        for id in sessions.started_since(*since) {
            self.children.want(&id, Some(call.clone()), None, None);
        }
    }

    /// Report the text streamed so far.
    fn flush(&mut self) -> Option<AgentEvent> {
        let text = std::mem::take(&mut self.text);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.spoke = true;
        Some(AgentEvent::Text(text.to_owned()))
    }

    fn finish(&mut self, result: RunResult) -> Vec<AgentEvent> {
        let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
        self.finished = true;
        // Whatever the children recorded before the run ended goes before its end.
        self.children.poll(&mut events);
        let text = result.text.trim().to_owned();
        let (outcome, answer) = match result.exit_code {
            0 => {
                let unheard = !self.spoke || result.replay_gap;
                if unheard && !text.is_empty() {
                    events.push(AgentEvent::Text(text.clone()));
                }
                (Outcome::Success, Some(text).filter(|text| !text.is_empty()))
            }
            130 => (failure("Hermes was stopped".to_owned()), None),
            code => {
                let message = result
                    .error
                    .filter(|error| !error.trim().is_empty())
                    .or(Some(text).filter(|text| !text.is_empty()))
                    .unwrap_or_else(|| format!("Hermes failed with exit code {code}"));
                (failure(message), None)
            }
        };
        events.push(AgentEvent::Finished {
            outcome,
            result: answer,
            // The stream has no price.
            cost_usd: None,
            turns: None,
            usage: result.tokens.usage(),
            last_call_usage: None,
            context_window: None,
        });
        events
    }

    fn event(&mut self, event: Event) -> Vec<AgentEvent> {
        match event {
            event @ Event::System { .. } => vec![other("system", &event)],
            Event::Text { text } => {
                self.text.push_str(&text);
                vec![AgentEvent::TextDelta(text)]
            }
            Event::ToolUse {
                name,
                tool_call_id,
                input,
            } => {
                let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
                if name == DELEGATE {
                    self.delegating = Some(tool_call_id.clone().unwrap_or_else(|| name.clone()));
                }
                events.push(AgentEvent::ToolCall {
                    id: tool_call_id.unwrap_or_else(|| name.clone()),
                    name,
                    input,
                });
                events
            }
            Event::ToolResult {
                name,
                tool_call_id,
                output,
                is_error,
            } => {
                // The children are done: read what they recorded before the call's result.
                let mut events = Vec::new();
                if name == DELEGATE {
                    self.discover();
                    self.children.poll(&mut events);
                    self.delegating = None;
                }
                events.push(AgentEvent::ToolResult {
                    id: tool_call_id.unwrap_or(name),
                    output: tool_output(&output),
                    is_error,
                });
                events
            }
            event @ Event::Result(_) if self.finished => vec![other("after_finished", &event)],
            Event::Result(result) => self.finish(result),
        }
    }
}

impl Decoder for HermesDecoder {
    fn idle(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        self.discover();
        self.children.poll_due(&mut events);
        events
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let event = match parse_line(line) {
            None => return Vec::new(),
            Some(Line::Noise(text)) => return vec![other("noise", text)],
            Some(Line::Event(event)) => *event,
        };
        let mut events = Vec::new();
        if !self.started {
            self.started = true;
            events.extend(
                self.session
                    .clone()
                    .map(|session_id| AgentEvent::SessionStarted {
                        session_id,
                        model: None,
                    }),
            );
        }
        match event {
            Open::Known(event) => events.extend(self.event(event)),
            Open::Unknown(raw) => events.push(match shape_error::<Event>(&raw) {
                Some((tag, error)) => {
                    tracing::warn!(%tag, %error, "hermes stream-json: known type with an unexpected shape");
                    other(&format!("malformed/{tag}"), raw)
                }
                None => other("unknown/event", raw),
            }),
        }
        events
    }
}

#[cfg(test)]
mod tests;
