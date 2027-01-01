//! The Cline driver (`cline --json --yolo`), for Cline 3 ([`MIN_VERSION`]), tested on 3.0.77.
//!
//! Cline bills the provider set up in it (`cline auth`): OT passes no other provider's key (an
//! operator adds one through the passthrough), so there is no account to attribute. It has no
//! command that lists models, so the ones offered are its own default ([`DEFAULT_MODEL`], no flag)
//! and the one of each provider in its settings file; any other `<provider>/<model>` works too.
//! A model named in a run also becomes Cline's own last-used one: it saves every choice.
//!
//! ## Sessions
//!
//! `--json` refuses `--id`, so Cline cannot resume a session without a person at its screen. Each
//! turn is therefore a session of its own, saved in the thread's folder under [`ROOT`]
//! (`CLINE_SESSION_DATA_DIR`), and a later turn's prompt carries the conversation so far
//! ([`history`]). OT's id is that folder's name. Cline's `--data-dir` would do the same, but it
//! moves the login too, and a run must use the user's. The folder holds the conversation, so it
//! is removed with the thread or the plan run it belonged to ([`AgentDriver::forget_session`]).
//!
//! ## Access: full only
//!
//! Every run is `--yolo`, which approves every tool. Without it a headless run is refused each
//! call, reading included, and starts a daemon that outlives it. A request for less than full
//! access is refused.
//!
//! In this mode Cline has tools for files and the shell, and ends a run by calling
//! [`SUBMIT`]; its `skills` tool is off, so a skill loads only as a slash command at the start of
//! a prompt, or when the model reads its file.
//!
//! ## MCP servers
//!
//! A run with a server set ([`RunRequest::mcp`]) gets exactly that set, as a settings file in the
//! thread's folder (`CLINE_MCP_SETTINGS_PATH`). Cline fills in no `${VAR}`: a stdio server that has
//! any is started through `sh`, which does ([`crate::goose::shell_line`]), and an HTTP one is left
//! out, as its secret would have to be in the file. So is a server limited to some of its tools,
//! which Cline has no way to say.
//!
//! ## Project files
//!
//! `AGENTS.md` and rules load as text. A repository's Cline hooks (`.cline/hooks`,
//! `.clinerules/hooks`) and plugins (`.cline/plugins`) run as code, and hooks cannot be turned off.
//!
//! Cline asks before it works in a folder it has not been told to trust, and refuses a headless run
//! there. OT answers for the folders it runs Cline in ([`TRUST_ENV`]), as a new worktree is never on
//! the user's list and nobody is there to ask. So the hooks and plugins of any repository OT runs
//! Cline in do run, which adds little to what full access allows already. The variable holds for that
//! one process: the folder is not added to the user's trusted ones.

pub mod events;
pub mod history;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_api::domain::{
    ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport, McpResolvedValue,
    McpServerSpec, ModelOption, TokenUsage,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use self::events::{Content, Event, Line, RunResult, Step, parse_line, tool_output};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt,
    UsageLimit,
};

/// The driver's id.
pub const ID: &str = "cline";

/// The `cline` on PATH, or `$OT_CLINE_BIN`.
pub const BINARY: Binary = Binary {
    name: "cline",
    aliases: &[],
    override_env: "OT_CLINE_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://docs.cline.bot",
        commands: &["npm install -g cline"],
    },
};

/// The oldest Cline, as (major, minor), the driver runs: Cline 2 is another program.
pub const MIN_VERSION: (u64, u64) = (3, 0);

/// The model id that means Cline's own default: no flags.
pub const DEFAULT_MODEL: &str = "default";
/// Cline's `--thinking` levels, lowest first.
const EFFORTS: &[&str] = &["none", "low", "medium", "high", "xhigh"];
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;

/// The tool a run ends with. Its call is the end of the run, not a step of it.
pub const SUBMIT: &str = "submit_and_exit";
/// What heads that tool's result.
const SUBMITTED: &str = "Submission recorded";

/// Where the threads' folders are, under the home folder.
pub const ROOT: &str = ".openthrottle/cline";
/// The variable Cline reads where to save sessions from: a thread's folder.
pub const SESSIONS_ENV: &str = "CLINE_SESSION_DATA_DIR";
/// The variable Cline reads the path of its MCP settings from.
pub const MCP_ENV: &str = "CLINE_MCP_SETTINGS_PATH";
/// The variable that has Cline trust the folder it runs in, for that run (see *Project files*).
pub const TRUST_ENV: &str = "CLINE_TRUST_WORKSPACE";

/// Cline, run non-interactively.
#[derive(Clone, Debug)]
pub struct ClineDriver {
    /// The executable: `cline` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
    /// The folder of the threads' folders ([`ROOT`]); `None` without a home folder.
    pub root: Option<PathBuf>,
    /// Cline's provider settings; `None` without a home folder.
    pub providers: Option<PathBuf>,
}

impl Default for ClineDriver {
    fn default() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            program: BINARY.program(),
            root: ot_platform::home_from(var).map(|home| home.join(ROOT)),
            providers: providers_path(var),
        }
    }
}

/// Where Cline keeps its provider settings, in the environment `var` reads.
fn providers_path(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(path) = var("CLINE_PROVIDER_SETTINGS_PATH") {
        return Some(path.into());
    }
    let data = var("CLINE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| var("CLINE_DIR").map(|dir| Path::new(&dir).join("data")))
        .or_else(|| ot_platform::home_from(&var).map(|home| home.join(".cline").join("data")))?;
    Some(data.join("settings").join("providers.json"))
}

/// The `<provider>/<model>` of each provider in the settings file's `text`, sorted. The file holds
/// the logins too: nothing else of it is read.
#[must_use]
pub fn parse_models(text: &str) -> Vec<String> {
    let settings: Value = serde_json::from_str(text).unwrap_or_default();
    let mut models: Vec<String> = settings["providers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(provider, entry)| {
            let model = entry["settings"]["model"].as_str()?;
            (!model.is_empty()).then(|| format!("{provider}/{model}"))
        })
        .collect();
    models.sort();
    models
}

/// `values` as plain text; `None` when one is a secret or holds a `${VAR}` reference.
fn plain(values: &BTreeMap<String, McpResolvedValue>) -> Option<BTreeMap<&str, &str>> {
    values
        .iter()
        .map(|(key, value)| match value {
            McpResolvedValue::Plain { value } if !value.contains("${") => {
                Some((key.as_str(), value.as_str()))
            }
            _ => None,
        })
        .collect()
}

/// `spec` as Cline's MCP settings name it, or why Cline cannot be given it.
fn server(spec: &McpServerSpec) -> Result<Value, &'static str> {
    if !spec.allowed_tools.iter().any(|tool| tool == "*") {
        return Err("it is limited to some of its tools");
    }
    match &spec.transport {
        McpResolvedTransport::Stdio { command, args, env } => {
            Ok(match crate::goose::shell_line(command, args, env) {
                Some(line) => {
                    let shell = crate::goose::line_shell().ok_or(ot_platform::shell::NO_SHELL)?;
                    json!({"type": "stdio", "command": shell, "args": ["-c", line]})
                }
                // No secret and no reference in it, or there would be a line.
                None => json!({
                    "type": "stdio", "command": command, "args": args, "env": plain(env).unwrap_or_default(),
                }),
            })
        }
        McpResolvedTransport::Http { url, headers } => match plain(headers) {
            Some(headers) if !url.contains("${") => {
                Ok(json!({"type": "streamableHttp", "url": url, "headers": headers}))
            }
            _ => Err("its URL or headers hold a secret"),
        },
    }
}

/// Cline's MCP settings file for a run with the servers of `mcp`.
#[must_use]
pub fn mcp_settings(mcp: &McpResolution) -> Value {
    let mut servers = Map::new();
    for spec in &mcp.included {
        match server(spec) {
            Ok(value) => {
                servers.insert(spec.name.as_str().to_owned(), value);
            }
            Err(why) => {
                tracing::warn!(
                    server = spec.name.as_str(),
                    why,
                    "MCP server left out of Cline"
                );
            }
        }
    }
    json!({ "mcpServers": servers })
}

impl ClineDriver {
    /// The argument vector for `request`, in the order the recordings carry it. The prompt is
    /// last, after `--`, so one that starts with `-` is no flag.
    #[must_use]
    pub fn args(request: &RunRequest, history: Option<String>) -> Vec<String> {
        let mut args: Vec<String> = vec!["--json".into(), "--yolo".into()];
        if let Some(model) = request.model.as_ref().filter(|m| *m != DEFAULT_MODEL) {
            match model.split_once('/') {
                Some((provider, model)) => {
                    args.push(format!("--provider={provider}"));
                    args.push(format!("--model={model}"));
                }
                None => args.push(format!("--model={model}")),
            }
        }
        if let Some(effort) = &request.effort {
            args.push(format!("--thinking={effort}"));
        }
        let mut prompt = history::with_context(&request.prompt, &Self::context(request, history));
        // Cline takes a prompt of one word for a mistyped command.
        if !prompt.contains(char::is_whitespace) {
            prompt.push('\n');
        }
        args.extend(["--".to_owned(), prompt]);
        args
    }

    /// What goes with the prompt, as Cline has no flag for it (its `--system` replaces its own
    /// system prompt): the request's system prompt, the extra directories and the conversation.
    fn context(request: &RunRequest, history: Option<String>) -> Vec<String> {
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
        parts.extend(history);
        parts.retain(|part| !part.is_empty());
        parts
    }

    /// Make the thread's folder, with its MCP settings in it; returns the run's variables.
    fn prepare(request: &RunRequest, folder: &Path) -> std::io::Result<Vec<(OsString, OsString)>> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(folder)?;
        let mut env: Vec<(OsString, OsString)> = vec![
            (SESSIONS_ENV.into(), folder.into()),
            // It would replace the CLI under other runs.
            ("CLINE_NO_AUTO_UPDATE".into(), "1".into()),
            // A headless run in a folder not on the user's trusted list is refused without it.
            (TRUST_ENV.into(), "1".into()),
        ];
        if let Some(mcp) = &request.mcp {
            let path = folder.join("mcp.json");
            std::fs::write(&path, mcp_settings(mcp).to_string())?;
            env.push((MCP_ENV.into(), path.into()));
        }
        Ok(env)
    }

    fn settings(&self) -> Option<String> {
        std::fs::read_to_string(self.providers.as_ref()?).ok()
    }
}

impl AgentDriver for ClineDriver {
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
            name: "Cline's default".to_owned(),
            is_default: true,
            context_window: None,
            removed: false,
        }];
        let listed = self.settings().map(|text| parse_models(&text));
        models.extend(listed.into_iter().flatten().filter_map(|id| {
            let (provider, model) = id.split_once('/')?;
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
            name: "Cline".to_owned(),
            models,
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            // Cline's own setting, or the model's.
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
            no_tools: false,
            mcp: true,
            images: true,
            native_subagents: false,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    /// Cline has no provider set up, and its environment names no key.
    fn unavailable(&self) -> Option<String> {
        let none = self
            .settings()
            .is_none_or(|text| parse_models(&text).is_empty())
            && std::env::var_os("CLINE_API_KEY").is_none();
        none.then(|| "Cline has no model to run: set up a provider with `cline auth`".into())
    }

    fn version_gated(&self) -> bool {
        true
    }

    fn unsupported_version(&self, version: &str) -> Option<String> {
        let (major, minor) = MIN_VERSION;
        (crate::pi::version_of(version)? < MIN_VERSION).then(|| {
            format!(
                "Cline {} is too old: OpenThrottle needs Cline {major}.{minor} or later (run `cline update`)",
                version.trim()
            )
        })
    }

    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Requested,
            // The driver's own block in the prompt, which a later turn can leave out.
            system_prompt: SystemPrompt::Flag,
            cwd_as_add_dir: false,
            // Cline adds a piped stdin to the prompt, and waits for its end.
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
                "Cline runs only with full access: it has no mode that limits a headless run"
                    .to_owned(),
            );
        }
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "Cline has no thinking effort {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        let (id, resumed) = match &request.session {
            Session::New(id) => (*id, false),
            // It names a folder, so it must be what OT itself gave out.
            Session::Resume(id) => (
                Uuid::parse_str(id).map_err(|_| format!("Cline has no session {id:?}"))?,
                true,
            ),
            Session::Fork { .. } => {
                return Err("Cline cannot fork a session non-interactively".to_owned());
            }
        };
        let folder = self
            .root
            .as_ref()
            .ok_or("Cline needs a home folder ($HOME) to keep its sessions in")?
            .join(id.to_string());
        let history = resumed.then(|| history::read(&folder)).flatten();
        let env = Self::prepare(request, &folder)
            .map_err(|err| format!("could not prepare {}: {err}", folder.display()))?;
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request, history)
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env,
        })
    }

    /// The thread's folder: its turns' sessions, which hold the conversation.
    fn forget_session(&self, session_id: &str) -> std::io::Result<()> {
        crate::driver::remove_session_folder(self.root.as_deref(), session_id)
    }

    /// Cline's own settings, its account's key among them; a login is found through `HOME`.
    /// Other providers' keys come only from the operator's passthrough.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &[],
            prefixes: &["CLINE_"],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClineDecoder::default())
    }

    fn decoder_for(&self, spec: &CommandSpec) -> Box<dyn Decoder> {
        let session = spec
            .env
            .iter()
            .find(|(name, _)| name == SESSIONS_ENV)
            .and_then(|(_, folder)| Path::new(folder).file_name())
            .map(|id| id.to_string_lossy().into_owned());
        Box::new(ClineDecoder {
            session,
            ..ClineDecoder::default()
        })
    }

    /// A run that could not start says why on stderr, as a JSON line among Node's warnings.
    fn exit_without_result(&self, code: Option<i32>, stderr: &str) -> Outcome {
        let said = stderr
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|line| line["type"] == "error")
            .filter_map(|line| line["message"].as_str().map(str::to_owned))
            .next_back();
        match said {
            Some(message) => failure(message),
            None => Outcome::Error {
                message: format!(
                    "exited with {} before finishing: {}",
                    code.map_or_else(|| "a signal".to_owned(), |c| c.to_string()),
                    stderr.trim()
                ),
            },
        }
    }
}

/// Decodes one Cline run.
#[derive(Debug, Default)]
pub struct ClineDecoder {
    /// The thread's id.
    session: Option<String>,
    started: bool,
    finished: bool,
    /// The reasoning streamed so far, not yet reported.
    reasoning: String,
    /// This model call's reasoning was reported.
    reasoned: bool,
    /// The text since the last tool ran: the answer, if the run ends here.
    answer: Option<String>,
    /// The model ended its turn on [`Self::answer`]. Cline then tells it to call [`SUBMIT`], and
    /// what it says to that is not the answer.
    answered: bool,
    /// What [`SUBMIT`] was called with.
    summary: Option<String>,
    /// The calls of [`SUBMIT`], whose results are left out too.
    submits: HashSet<String>,
    /// The tokens of the latest model call.
    last_call: Option<TokenUsage>,
    /// The run's last error was one Cline classed `context_window_exceeded` and could not recover
    /// from (it compacts and retries once by itself first).
    context_full: bool,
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
            tracing::warn!(%tag, %error, "cline --json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// How a run that failed with `message` ended. The wordings of a spent allowance are Cline's for
/// its own plans and free models (3.0.76), and the providers' ([`crate::pi::is_usage_limit`]).
fn failure(message: String) -> Outcome {
    let text = message.to_lowercase();
    let spent = [
        "clinepass limit",
        "free limit reached on model",
        "free model limit reached",
        "insufficient balance",
        "insufficient credits",
    ]
    .iter()
    .any(|wording| text.contains(wording));
    if spent || crate::pi::is_usage_limit(&message) {
        Outcome::UsageLimited(UsageLimit {
            window: None,
            resets_at: None,
        })
    } else {
        crate::driver::error_outcome(message)
    }
}

impl ClineDecoder {
    /// Report the reasoning streamed so far.
    fn flush(&mut self) -> Option<AgentEvent> {
        let text = std::mem::take(&mut self.reasoning);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.reasoned = true;
        Some(AgentEvent::Thinking(text.to_owned()))
    }

    fn content_start(&mut self, content: Content) -> Vec<AgentEvent> {
        match content.content_type.as_str() {
            "reasoning" => {
                self.reasoning
                    .push_str(content.reasoning.as_deref().unwrap_or_default());
                Vec::new()
            }
            "text" => {
                let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
                events.extend(
                    content
                        .text
                        .filter(|text| !text.is_empty())
                        .map(AgentEvent::TextDelta),
                );
                events
            }
            "tool" => {
                let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
                let id = content.tool_call_id.unwrap_or_default();
                let name = content.tool_name.unwrap_or_default();
                if name == SUBMIT {
                    self.summary = content.input["summary"].as_str().map(str::to_owned);
                    self.submits.insert(id);
                } else {
                    self.answer = None;
                    self.answered = false;
                    events.push(AgentEvent::ToolCall {
                        id,
                        name,
                        input: content.input,
                    });
                }
                events
            }
            _ => vec![other("content_start", &content)],
        }
    }

    fn content_end(&mut self, content: Content) -> Vec<AgentEvent> {
        match content.content_type.as_str() {
            "reasoning" => {
                let flushed = self.flush();
                if flushed.is_none() && !self.reasoned {
                    self.reasoning = content.reasoning.unwrap_or_default();
                    return self.flush().into_iter().collect();
                }
                flushed.into_iter().collect()
            }
            "text" => {
                let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
                let text = content.text.unwrap_or_default().trim().to_owned();
                if !text.is_empty() {
                    if !self.answered {
                        self.answer = Some(text.clone());
                    }
                    events.push(AgentEvent::Text(text));
                }
                events
            }
            "tool" => {
                let (output, is_error) = tool_output(&content);
                let id = content.tool_call_id.unwrap_or_default();
                if self.submits.contains(&id) {
                    if is_error {
                        self.summary = None;
                    }
                    return vec![other("submitted", output)];
                }
                vec![AgentEvent::ToolResult {
                    id,
                    output,
                    is_error,
                }]
            }
            _ => vec![other("content_end", &content)],
        }
    }

    fn step(&mut self, step: Step) -> Vec<AgentEvent> {
        match step {
            Step::IterationStart => {
                let flushed = self.flush();
                self.reasoned = false;
                flushed.into_iter().collect()
            }
            Step::ContentStart(content) => self.content_start(content),
            Step::ContentEnd(content) => self.content_end(content),
            Step::Usage(usage) => {
                self.last_call = usage.tokens().or(self.last_call);
                Vec::new()
            }
            step @ Step::IterationEnd => {
                self.answered = self.answer.is_some();
                vec![other("step", &step)]
            }
            Step::Error {
                recoverable,
                error_class,
            } => {
                self.context_full =
                    !recoverable && error_class.as_deref() == Some("context_window_exceeded");
                let step = Step::Error {
                    recoverable,
                    error_class,
                };
                vec![other("step", &step)]
            }
            step @ (Step::ContentUpdate(_) | Step::Notice | Step::Done) => {
                vec![other("step", &step)]
            }
        }
    }

    fn finish(&mut self, result: RunResult) -> Vec<AgentEvent> {
        let mut events: Vec<AgentEvent> = self.flush().into_iter().collect();
        self.finished = true;
        let (outcome, answer) = match result.finish_reason.as_str() {
            "completed" => {
                let answer = self.answer.take().or_else(|| {
                    // The answer is only in the tool call that ended the run.
                    let text = self
                        .summary
                        .take()
                        .unwrap_or_else(|| submitted(&result.text));
                    let text = Some(text).filter(|text| !text.is_empty())?;
                    events.push(AgentEvent::Text(text.clone()));
                    Some(text)
                });
                (Outcome::Success, answer)
            }
            reason if result.text.trim().is_empty() || reason == "aborted" => (
                Outcome::Error {
                    message: format!("Cline stopped: {reason}"),
                },
                None,
            ),
            _ => match failure(result.text.trim().to_owned()) {
                Outcome::Error { message } if self.context_full => {
                    (Outcome::ContextOverflow { message }, None)
                }
                outcome => (outcome, None),
            },
        };
        events.push(AgentEvent::Finished {
            outcome,
            result: answer,
            cost_usd: result.usage.cost(),
            turns: result.iterations.filter(|n| *n > 0),
            usage: result.usage.tokens(),
            last_call_usage: self.last_call,
            context_window: result
                .model
                .and_then(|model| model.info)
                .and_then(|info| info.context_window),
        });
        events
    }

    fn event(&mut self, event: Event, line: &str) -> Vec<AgentEvent> {
        let raw = |kind: &str| {
            vec![other(
                kind,
                serde_json::from_str(line.trim()).unwrap_or(Value::Null),
            )]
        };
        match event {
            Event::AgentEvent {
                event: Open::Unknown(raw),
            } => vec![unknown_or_malformed::<Step>("unknown/step", &raw)],
            Event::RunResult(_) if self.finished => raw("after_finished"),
            Event::RunResult(result) => self.finish(result),
            Event::AgentEvent {
                event: Open::Known(step),
            } => self.step(step),
            _ => raw("notice"),
        }
    }
}

/// The run's final text without what [`SUBMIT`] puts before it.
fn submitted(text: &str) -> String {
    text.strip_prefix(SUBMITTED)
        .and_then(|rest| rest.split_once(": "))
        .map_or(text, |(_, rest)| rest)
        .trim()
        .to_owned()
}

impl Decoder for ClineDecoder {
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
            Open::Unknown(raw) => events.push(unknown_or_malformed::<Event>("unknown/event", &raw)),
            Open::Known(event) => events.extend(self.event(event, line)),
        }
        events
    }
}

#[cfg(test)]
mod tests;
