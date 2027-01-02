//! The Grok driver (`grok --single=… --output-format streaming-json`).
//!
//! grok 1.0.92 takes the conversation id up front (`--session-id <uuid>`, as Claude does), resumes
//! with `--resume <id>` and forks with `--resume <from> --fork-session --session-id <new>`. It
//! reports the id only in its last event (`end.sessionId`); a SIGTERM still gets that `end`, with
//! `stopReason: "cancelled"`, so a stopped turn names its session too. A system prompt goes to `--rules` ("extra rules to append to the system
//! prompt"); `--system-prompt-override` would replace grok's own and lose its tool instructions.
//! The prompt is the value of `--single=`, one argv element, so a prompt that starts with `-` or
//! `---` is never read as a flag.
//!
//! grok's own headless `default`, `acceptEdits` and even `dontAsk` modes all wrote a file and ran
//! `touch` unasked (measured on 1.0.92, with no host setting widening them), so none of them
//! means supervised or edits-only. The access modes are pinned instead:
//!
//! | Access | argv | Measured |
//! | --- | --- | --- |
//! | supervised | `--permission-mode plan --tools <READ_TOOLS>` | read and search only: no write, no shell |
//! | auto-accept edits | `--permission-mode acceptEdits --tools <EDIT_TOOLS>` | only the listed built-in tools exist for the run, so no shell |
//! | full access | `--permission-mode bypassPermissions` | |
//!
//! `plan` alone is not read-only: in it the model ran `python3 -c …` through
//! `run_terminal_command`, and Python can write anywhere. Removing tools one by one
//! (`--disallowed-tools run_terminal_command`) is not enough either: the command then ran through
//! `monitor`. So both modes take an allowlist, which fails narrow: a tool a newer grok adds is
//! simply absent. MCP tools (`search_tool`, `use_tool`) stay, as they do for Claude.
//!
//! ## Allowed commands
//!
//! An automation's allowed commands are not passed (`allowed_commands: false`, plan 01a2804e): a
//! headless run treats `--allow` as nothing more than an auto-approval, never as a limit. Measured
//! on 1.0.92 with `--tools read_file,list_dir,grep,run_terminal_cmd --allow 'Bash(echo hello *)'`,
//! `touch pwned` ran unasked under `--permission-mode` `dontAsk`, `default` and `plan` alike, and
//! still did with `[features] support_permission = true` in the project's `.grok/config.toml`.
//! `--deny 'Bash(touch *)'` did refuse it, but deny rules win over allow rules, so a deny list
//! cannot leave only the allowed commands. Giving a supervised run the shell tool with these flags
//! would therefore run every command, so its shell stays removed. (The shell's ID for `--tools` is
//! `run_terminal_cmd`; `run_terminal_command`, the name the model sees, names no tool there.)
//!
//! A session works only in its working directory: `--add-dir` is refused ("additionalDirectories
//! is not supported"), so a turn takes one target. See [`events`] for the stream model.

pub mod children;
pub mod events;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;

use ot_api::domain::{
    AgentCommand, ChatAccess, DriverCapabilities, ModelOption, OutputTail, TokenUsage,
};
use serde_json::Value;

use self::events::{End, Event, Line, ToolCallUpdate, parse_line};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt,
    UsageLimit,
};

/// The `grok` on PATH, or `$OT_GROK_BIN`.
pub const BINARY: Binary = Binary {
    name: "grok",
    aliases: &[],
    override_env: "OT_GROK_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://www.npmjs.com/package/@xai-official/grok",
        commands: &["npm i -g @xai-official/grok"],
    },
};

/// What grok-4.7 lists in `~/.grok/models_cache.json` (`reasoning_efforts`), lowest first.
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
/// grok-4.7's own default (`reasoning_effort`).
const DEFAULT_EFFORT: &str = "high";
/// The one model `grok models` lists (1.0.92).
const MODEL: &str = "grok-4.7";
const CONTEXT_WINDOW: u64 = 256_000;
/// The working directory only: grok refuses `--add-dir` for a headless session.
const MAX_TARGETS: u32 = 1;
/// The built-in tools a supervised run has: reading and searching files.
const READ_TOOLS: &str = "read_file,list_dir,grep";
/// The arguments of a run without tools (measured on 1.0.92). An empty `--tools` is ignored and
/// one that names no tool leaves them all, so it allows one tool, which the denylist (it wins)
/// takes away again with the two MCP meta-tools that outlive any allowlist.
const NO_TOOLS: [&str; 4] = [
    "--tools",
    "todo_write",
    "--disallowed-tools",
    "todo_write,search_tool,use_tool",
];
/// The built-in tools an auto-accept-edits run has: reading, searching and editing files.
const EDIT_TOOLS: &str = "read_file,list_dir,grep,write,search_replace";

/// Grok Build, run non-interactively with `grok --single=… --output-format streaming-json`.
#[derive(Clone, Debug)]
pub struct GrokDriver {
    /// The executable: `grok` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for GrokDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

impl GrokDriver {
    /// The argument vector for `request`, in the order the recordings carry it.
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        let mut args = vec![
            format!("--single={}", request.prompt),
            "--output-format".to_owned(),
            "streaming-json".to_owned(),
        ];
        if let Some(cwd) = &request.cwd {
            args.extend(["--cwd".to_owned(), cwd.to_string_lossy().into_owned()]);
        }
        match request.permission {
            _ if request.no_tools => {
                args.extend(["--permission-mode", "plan"].map(str::to_owned));
                args.extend(NO_TOOLS.map(str::to_owned));
            }
            PermissionMode::Default => {
                args.extend(["--permission-mode", "plan", "--tools", READ_TOOLS].map(str::to_owned))
            }
            PermissionMode::AcceptEdits => args.extend(
                ["--permission-mode", "acceptEdits", "--tools", EDIT_TOOLS].map(str::to_owned),
            ),
            // Every tool, as full access: the classifier judges each call (live tests, plan 01a29438).
            PermissionMode::Auto => {
                args.extend(["--permission-mode".to_owned(), "auto".to_owned()]);
            }
            PermissionMode::Bypass => {
                args.extend([
                    "--permission-mode".to_owned(),
                    "bypassPermissions".to_owned(),
                ]);
            }
        }
        match &request.session {
            Session::New(id) => args.extend(["--session-id".to_owned(), id.to_string()]),
            Session::Resume(id) => args.extend(["--resume".to_owned(), id.clone()]),
            Session::Fork { from, new } => args.extend([
                "--resume".to_owned(),
                from.clone(),
                "--fork-session".to_owned(),
                "--session-id".to_owned(),
                new.to_string(),
            ]),
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["--reasoning-effort".to_owned(), effort.clone()]);
        }
        if let Some(system) = &request.append_system_prompt {
            args.push(format!("--rules={system}"));
        }
        args
    }
}

impl AgentDriver for GrokDriver {
    /// Every entry is refused: a headless run's `--allow` rules approve commands but limit none,
    /// so the shell would run anything (see the module docs). The ACP driver may replace this
    /// (plan 01a2804e).
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Unsupported
    }

    fn id(&self) -> &'static str {
        "grok"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Grok".to_owned(),
            models: vec![ModelOption {
                id: MODEL.to_owned(),
                name: "Grok 4.7".to_owned(),
                is_default: true,
                context_window: Some(CONTEXT_WINDOW),
                removed: false,
            }],
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: DEFAULT_EFFORT.to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: true,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            // Live-tested on 1.0.92 and refused (plan 01a2804e): see the module docs.
            allowed_commands: false,
            hide_skills: false,
            no_tools: true,
            mcp: false,
            images: true,
            native_subagents: true,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    /// grok takes the id up front and has a flag for extra system rules, as Claude does. Stdin is
    /// closed: with no prompt words it would read the prompt from stdin.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Requested,
            system_prompt: SystemPrompt::Flag,
            cwd_as_add_dir: false,
            close_stdin: true,
            duplex: false,
        }
    }

    /// `grok` works only in its working directory ([`Self::command`] refuses an extra one).
    fn takes_extra_dirs(&self) -> bool {
        false
    }

    fn stage_images(
        &self,
        request: &mut RunRequest,
    ) -> Result<Option<crate::driver::StagedImages>, String> {
        crate::driver::StagedImages::stage_request(request)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.adapted(&self.traits()).with_image_paths();
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "grok has no effort {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        if !request.add_dirs.is_empty() {
            return Err(
                "grok works only in its working directory: it takes no extra directory".to_owned(),
            );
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
        crate::AccountSource::GrokAuthFile
    }

    /// An API key, or another grok home; a login is found through `HOME` (`~/.grok`).
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["XAI_API_KEY", "GROK_CODE_XAI_API_KEY", "GROK_HOME"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(GrokDecoder::default())
    }

    /// A run's decoder reads grok's own subagents from the sessions under `$GROK_HOME`, by the
    /// session id the run's arguments give ([`children`]).
    fn decoder_for(&self, spec: &CommandSpec) -> Box<dyn Decoder> {
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let after = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|at| args.get(at + 1))
                .cloned()
        };
        let session = after("--session-id").or_else(|| after("--resume"));
        let home = grok_home(|name| {
            spec.env
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(name))
        });
        match (home, session) {
            (Some(home), Some(session)) => Box::new(GrokDecoder::with_children(
                children::GrokSessions::new(&home, &session),
            )),
            _ => self.decoder(),
        }
    }
}

/// `$GROK_HOME`, or `~/.grok` (`var` reads the environment).
pub fn grok_home(var: impl Fn(&str) -> Option<OsString>) -> Option<std::path::PathBuf> {
    let set = |name: &str| {
        var(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    set("GROK_HOME").or_else(|| ot_platform::home_from(&var).map(|home| home.join(".grok")))
}

/// A `spawn_subagent` call that has not returned: what it asked for.
#[derive(Clone, Debug, Default)]
struct Spawn {
    description: Option<String>,
    prompt: Option<String>,
    /// It returns at once, with its child still running.
    background: bool,
    /// The child its prompt named, before the call returned.
    child: Option<String>,
}

/// The id a background spawn's result text names (it has no `rawOutput.subagent_id`).
fn background_id(result: &str) -> Option<&str> {
    result
        .lines()
        .find_map(|line| line.strip_prefix("subagent_id: "))
        .map(str::trim)
}

/// A call streamed while a background child runs that no record holds yet: grok can print a
/// call before it has written it, so whose it is is not known.
#[derive(Debug)]
struct Held {
    id: String,
    /// The call and its updates so far, in stream order.
    events: Vec<(Event, Value)>,
}

/// Decodes one grok run.
#[derive(Debug, Default)]
pub struct GrokDecoder {
    /// A `Finished` was already sent.
    finished: bool,
    /// The reasoning deltas so far, sent whole when the next text or tool call starts.
    thought: String,
    /// The answer deltas since the last tool call: a segment, sent whole as `Text` when a tool call
    /// starts or the run ends. The last one is the answer.
    text: String,
    /// Tool calls whose `ToolCall` was sent, and their names, so an update without a start still
    /// gets one.
    opened: HashSet<String>,
    names: std::collections::HashMap<String, String>,
    /// A call was refused for lack of approval: why a `cancelled` turn ended.
    denial: Option<String>,
    /// The usage of the latest model call.
    last_call_usage: Option<TokenUsage>,
    /// grok's own subagents ([`children`]).
    children: crate::subagents::Children,
    /// Where they are recorded, to link each to its call before the call returns.
    sessions: Option<children::GrokSessions>,
    /// The `spawn_subagent` calls still running, by call id. While a foreground one is, every
    /// other event of the stream is a child's.
    spawns: BTreeMap<String, Spawn>,
    /// The background children still streaming among the run's own events: from their spawn's
    /// return until a wait call returns with them ended.
    background: BTreeSet<String>,
    /// The `get_command_or_subagent_output` calls still running, with the ids they wait for.
    waits: BTreeMap<String, Vec<String>>,
    /// A background child streamed during the current segment, so its text and thinking in the
    /// stream may be the child's: they are read from the run's own record instead.
    mixed: bool,
    /// The run's own latest tool call, where the current segment starts.
    last_call: Option<String>,
    /// The children's tool calls seen in the stream, kept out of the run's timeline.
    foreign: HashSet<String>,
    /// Calls waiting for a record to say whose they are ([`Self::release`]).
    held: Vec<Held>,
    /// When the children's records were last listed.
    listed: Option<std::time::Instant>,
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
            tracing::warn!(%tag, %error, "grok streaming-json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether a failed call's text says it was refused for lack of approval: grok writes "User
/// cancelled the execution for tool `…`" on the call, and "permission required: … a headless run
/// cannot ask for approval" on stderr.
fn is_denial(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("cancelled the execution") || text.contains("permission required")
}

/// Whether `text` says the plan's usage is spent. Measured on 1.0.92's free tier, as an `error`
/// event: "You’ve reached your free Grok Build usage limit for now. Get SuperGrok for much higher
/// limits, or try again later" (no reset time). The rest are the xAI API's wording for credits and
/// spending limits. A rate limit is retried inside grok and is not one.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "usage limit",
        "spending limit",
        "exhausted your",
        "out of credits",
        "insufficient credits",
        "no credits",
        "quota exceeded",
        "exceeded your quota",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

impl GrokDecoder {
    /// A decoder that reports grok's own subagents from `sessions` ([`children`]).
    #[must_use]
    pub fn with_children(sessions: children::GrokSessions) -> Self {
        Self {
            children: crate::subagents::Children::new(Some(Box::new(sessions.clone()))),
            sessions: Some(sessions),
            ..Self::default()
        }
    }

    /// Whether a child is running inside a foreground `spawn_subagent` call, so the stream's
    /// other events are its own.
    fn spawning(&self) -> bool {
        self.children.enabled() && self.spawns.values().any(|spawn| !spawn.background)
    }

    /// Whether the stream's events may be a background child's as well as the run's.
    fn in_background(&self) -> bool {
        !self.background.is_empty() || self.spawns.values().any(|spawn| spawn.background)
    }

    /// Name each child grok has recorded under the pending call whose prompt is its own; with
    /// `all`, also those no pending call claims (the run's end).
    fn link_children(&mut self, force: bool, all: bool) {
        if !force
            && self
                .listed
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(750))
        {
            return;
        }
        let Some(sessions) = self.sessions.as_mut() else {
            return;
        };
        self.listed = Some(std::time::Instant::now());
        for meta in sessions.children() {
            if self.children.knows(&meta.id) {
                continue;
            }
            let call = self
                .spawns
                .iter_mut()
                .find(|(_, spawn)| spawn.prompt.is_some() && spawn.prompt == meta.prompt)
                .map(|(id, spawn)| {
                    spawn.child = Some(meta.id.clone());
                    id.clone()
                });
            if call.is_some() || all {
                self.children
                    .want(&meta.id, call, meta.description, meta.prompt);
            }
        }
    }

    /// The thinking so far, whole, if any.
    fn flush_thought(&mut self, events: &mut Vec<AgentEvent>) {
        let thought = std::mem::take(&mut self.thought);
        if !thought.trim().is_empty() {
            events.push(AgentEvent::Thinking(thought));
        }
    }

    /// The answer segment so far, whole, if any; it is also kept as the answer.
    fn flush_text(&mut self, events: &mut Vec<AgentEvent>) -> Option<String> {
        let text = std::mem::take(&mut self.text);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        events.push(AgentEvent::Text(text.to_owned()));
        Some(text.to_owned())
    }

    /// The segment's thinking and text, ending at the run's call `until` (`None`: the run's
    /// end); returns its last text. After a background child streamed, they are the ones the
    /// run's own record holds, and the stream's only if that cannot be read.
    fn flush_segment(
        &mut self,
        until: Option<&str>,
        events: &mut Vec<AgentEvent>,
    ) -> Option<String> {
        let own = match (&mut self.sessions, &self.last_call) {
            (Some(sessions), Some(after)) if self.mixed => sessions.said_between(after, until),
            _ => None,
        };
        self.mixed = self.in_background();
        let Some(own) = own else {
            self.flush_thought(events);
            return self.flush_text(events);
        };
        self.thought.clear();
        self.text.clear();
        let answer = own.iter().rev().find_map(|step| match step {
            AgentEvent::Text(text) => Some(text.clone()),
            _ => None,
        });
        events.extend(own);
        answer
    }

    /// Keeps a call back, with its updates, while no record says whose it is. `true` when kept.
    fn hold(&mut self, event: &Event, raw: &Value) -> bool {
        match event {
            Event::ToolCall(call)
                if self.in_background()
                    && !self.spawning()
                    && call.tool_name.as_deref() != Some("spawn_subagent")
                    && self.sessions.as_mut().is_some_and(|s| {
                        !s.parents_call(&call.tool_call_id) && !s.childs_call(&call.tool_call_id)
                    }) =>
            {
                self.held.push(Held {
                    id: call.tool_call_id.clone(),
                    events: vec![(event.clone(), raw.clone())],
                });
                true
            }
            Event::ToolCallUpdate(update) => {
                let held = self.held.iter_mut().find(|h| h.id == update.tool_call_id);
                held.map(|h| h.events.push((event.clone(), raw.clone())))
                    .is_some()
            }
            _ => false,
        }
    }

    /// Takes up the held calls a record names by now: the run's own are decoded, a child's
    /// dropped. With `end`, a call no record names is taken as the run's.
    fn release(&mut self, end: bool, events: &mut Vec<AgentEvent>) {
        for held in std::mem::take(&mut self.held) {
            let Some(sessions) = self.sessions.as_mut() else {
                return;
            };
            if sessions.childs_call(&held.id) {
                self.foreign.insert(held.id);
            } else if end || sessions.parents_call(&held.id) {
                for (event, raw) in held.events {
                    events.extend(self.decoded(event, &raw));
                }
            } else {
                self.held.push(held);
            }
        }
    }

    /// A wait call returned: the background children it names that have ended stream no more.
    fn waited(&mut self, call: &str, events: &mut Vec<AgentEvent>) {
        let Some(ids) = self.waits.remove(call) else {
            return;
        };
        let Some(sessions) = self.sessions.as_mut() else {
            return;
        };
        for meta in sessions.children() {
            let ended = meta.status.as_deref().and_then(children::outcome_of);
            if ids.contains(&meta.id) && ended.is_some() {
                self.background.remove(&meta.id);
            }
        }
        self.children.poll(events);
    }

    fn open(&mut self, id: &str, name: &str, input: Value, events: &mut Vec<AgentEvent>) {
        if self.opened.insert(id.to_owned()) {
            events.push(AgentEvent::ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                input,
            });
        }
    }

    fn update(&mut self, update: &ToolCallUpdate) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if matches!(update.status.as_deref(), Some("completed" | "failed"))
            && let Some(spawn) = self.spawns.remove(&update.tool_call_id)
        {
            // The call returns its child's id: whatever is left of the child, then its end. A
            // background child is only just starting.
            let result = update.text();
            let child = update
                .raw_output
                .get("subagent_id")
                .and_then(Value::as_str)
                .or_else(|| background_id(&result).filter(|_| spawn.background))
                .map(str::to_owned)
                .or(spawn.child);
            if let Some(child) = child {
                self.children.want(
                    &child,
                    Some(update.tool_call_id.clone()),
                    spawn.description,
                    spawn.prompt,
                );
                if spawn.background && update.status.as_deref() == Some("completed") {
                    self.background.insert(child);
                }
            }
            self.link_children(true, false);
            self.children.poll(&mut events);
        }
        if matches!(update.status.as_deref(), Some("completed" | "failed")) {
            self.waited(&update.tool_call_id, &mut events);
        }
        let name = self
            .names
            .get(&update.tool_call_id)
            .cloned()
            .unwrap_or_else(|| "unknown".to_owned());
        self.open(&update.tool_call_id, &name, Value::Null, &mut events);
        match update.status.as_deref() {
            Some("completed") => events.push(AgentEvent::ToolResult {
                id: update.tool_call_id.clone(),
                output: update.text(),
                is_error: false,
            }),
            Some("failed") => {
                let text = update.text();
                events.push(AgentEvent::ToolResult {
                    id: update.tool_call_id.clone(),
                    output: text.clone(),
                    is_error: true,
                });
                if is_denial(&text) {
                    self.denial = Some(text.clone());
                    events.push(AgentEvent::PermissionDenied {
                        tool: name,
                        message: text,
                    });
                }
            }
            // The output so far, whole each time.
            Some("in_progress") => {
                let text = update.text();
                if !text.is_empty() {
                    events.push(AgentEvent::ToolOutput {
                        id: update.tool_call_id.clone(),
                        output: OutputTail::of(&text).text(),
                    });
                }
            }
            // `null`: the call's description.
            _ => {}
        }
        events
    }

    fn end(&mut self, end: End, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("end/after_finished", raw)];
        }
        self.finished = true;
        let mut events = Vec::new();
        let answer = self.flush_segment(None, &mut events);
        if let Some(session_id) = end.session_id {
            events.push(AgentEvent::SessionStarted {
                session_id,
                model: None,
            });
        }
        let outcome = match end.stop_reason.as_deref() {
            Some("end_turn") | None => Outcome::Success,
            Some("cancelled") => Outcome::Error {
                message: self.denial.take().map_or_else(
                    || "grok cancelled the turn".to_owned(),
                    |why| format!("grok stopped: a call needed approval a headless run cannot give ({why})"),
                ),
            },
            Some(reason) => Outcome::Error {
                message: format!("grok stopped: {reason}"),
            },
        };
        let usage = end.usage.as_ref().map(TokenUsage::from);
        events.push(AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then_some(answer)
                .flatten(),
            outcome,
            cost_usd: end.total_cost_usd,
            turns: end.num_turns,
            usage,
            last_call_usage: self.last_call_usage,
            context_window: Some(CONTEXT_WINDOW),
        });
        events
    }

    /// An event of a child's that the stream carried: kept out of the run's timeline, its tool
    /// list and its last call's usage. `None` for the run's own (the spawn calls' updates, the
    /// end, an error).
    ///
    /// While a foreground `spawn_subagent` call runs, everything else is a child's. A
    /// background child streams between the run's own events: its tool calls are the ones its
    /// record holds, and nothing says whose a usage line or tool list is, so neither is taken.
    /// Text and thinking are told apart later ([`Self::flush_segment`]).
    fn childs(&mut self, event: &Event, raw: &Value) -> Option<Vec<AgentEvent>> {
        if !self.spawning() {
            return match event {
                Event::ToolCall(call)
                    if self.in_background()
                        && self
                            .sessions
                            .as_mut()
                            .is_some_and(|s| s.childs_call(&call.tool_call_id)) =>
                {
                    self.foreign.insert(call.tool_call_id.clone());
                    Some(Vec::new())
                }
                Event::AvailableCommands(_) if self.in_background() => {
                    Some(vec![other("available_commands/subagent", raw)])
                }
                Event::Usage(_) if self.in_background() => Some(vec![other("usage/subagent", raw)]),
                _ => None,
            };
        }
        match event {
            Event::AvailableCommands(_) => Some(vec![other("available_commands/subagent", raw)]),
            Event::Thought(_) | Event::Text(_) => Some(Vec::new()),
            Event::ToolCall(call)
                if call.tool_name.as_deref() != Some("spawn_subagent")
                    && !self.spawns.contains_key(&call.tool_call_id) =>
            {
                self.foreign.insert(call.tool_call_id.clone());
                Some(Vec::new())
            }
            Event::ToolCallUpdate(update) if self.foreign.contains(&update.tool_call_id) => {
                Some(Vec::new())
            }
            Event::Usage(_) => Some(vec![other("usage/subagent", raw)]),
            _ => None,
        }
    }

    fn event(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.spawns.is_empty() {
            self.link_children(false, false);
        }
        self.children.poll_due(&mut events);
        let end = matches!(event, Event::End(_));
        self.release(end, &mut events);
        if self.hold(&event, raw) {
            return events;
        }
        events.extend(self.decoded(event, raw));
        events
    }

    /// An event whose owner is known, or is told apart by what it is.
    fn decoded(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if let Some(childs) = self.childs(&event, raw) {
            events.extend(childs);
            return events;
        }
        if let Event::ToolCallUpdate(update) = &event
            && self.foreign.contains(&update.tool_call_id)
        {
            // A child's call that ends after its spawn returned.
            return events;
        }
        if matches!(event, Event::End(_)) {
            self.link_children(true, true);
            self.children.poll(&mut events);
        }
        match event {
            Event::AvailableCommands(listed) => match commands(&listed) {
                Some(commands) => events.push(AgentEvent::Commands(commands)),
                None => events.push(other("available_commands", raw)),
            },
            Event::Thought(delta) => self.thought.push_str(&delta.data),
            Event::Text(delta) => {
                if !self.mixed {
                    self.flush_thought(&mut events);
                }
                if !delta.data.is_empty() {
                    self.text.push_str(&delta.data);
                    // Shown live only when it can only be the run's own.
                    if !self.in_background() {
                        events.push(AgentEvent::TextDelta(delta.data));
                    }
                }
            }
            Event::ToolCall(call) => {
                self.flush_segment(Some(&call.tool_call_id), &mut events);
                self.last_call = Some(call.tool_call_id.clone());
                let name = call
                    .tool_name
                    .clone()
                    .unwrap_or_else(|| "unknown".to_owned());
                self.names.insert(call.tool_call_id.clone(), name.clone());
                if name == "spawn_subagent" && self.children.enabled() {
                    let input = |key: &str| {
                        call.raw_input
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    };
                    let background = call.raw_input.get("background") == Some(&Value::Bool(true));
                    self.mixed |= background;
                    self.spawns.insert(
                        call.tool_call_id.clone(),
                        Spawn {
                            description: input("description"),
                            prompt: input("prompt"),
                            background,
                            child: None,
                        },
                    );
                }
                if name == "get_command_or_subagent_output" {
                    let ids = call.raw_input.get("task_ids").and_then(Value::as_array);
                    let ids = ids
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id.as_str().map(str::to_owned))
                        .collect();
                    self.waits.insert(call.tool_call_id.clone(), ids);
                }
                self.open(&call.tool_call_id, &name, call.raw_input, &mut events);
            }
            Event::ToolCallUpdate(update) => events.extend(self.update(&update)),
            Event::Usage(usage) => {
                self.last_call_usage = Some(TokenUsage::from(&usage.usage));
                events.push(other("usage", raw));
            }
            Event::End(end) => events.extend(self.end(end, raw)),
            Event::Error(error) => {
                if self.finished {
                    return vec![other("error/after_finished", raw)];
                }
                self.finished = true;
                let outcome = if is_usage_limit(&error.message) {
                    Outcome::UsageLimited(UsageLimit {
                        window: None,
                        resets_at: None,
                    })
                } else if error.message.trim().is_empty() {
                    Outcome::Error {
                        message: "grok reported an error".to_owned(),
                    }
                } else {
                    crate::driver::error_outcome(error.message)
                };
                events.push(AgentEvent::Finished {
                    outcome,
                    result: None,
                    cost_usd: None,
                    turns: None,
                    usage: None,
                    last_call_usage: None,
                    context_window: None,
                });
            }
        }
        events
    }
}

impl Decoder for GrokDecoder {
    /// A background child works while the stream is silent (the run waits on it).
    fn idle(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.spawns.is_empty() {
            self.link_children(false, false);
        }
        self.children.poll_due(&mut events);
        self.release(false, &mut events);
        events
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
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

/// Commands of Grok's that only work in its terminal UI, or that change what the app owns.
const HIDDEN_COMMANDS: &[&str] = &[
    "always-approve",
    "clear",
    "compact",
    "feedback",
    "hooks-add",
    "hooks-list",
    "hooks-remove",
    "hooks-trust",
    "hooks-untrust",
    "plugins",
    "reload-plugins",
    "session-info",
    "statusline",
];

/// The names of an `available_commands` line; `None` when it holds no list (a recording's).
fn commands(listed: &Value) -> Option<Vec<AgentCommand>> {
    let commands = listed.get("commands")?.as_array()?;
    Some(
        commands
            .iter()
            .filter_map(|command| {
                let name = command.as_str().or_else(|| command.get("name")?.as_str())?;
                if HIDDEN_COMMANDS.contains(&name) {
                    return None;
                }
                let description = command.get("description").and_then(Value::as_str);
                AgentCommand::reported(name, description.unwrap_or_default())
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;
    use crate::testing::{
        assert_context_overflow, assert_not_context_overflow, assert_usage_limited,
    };

    fn request(permission: PermissionMode) -> RunRequest {
        RunRequest {
            permission,
            cwd: Some(PathBuf::from(ot_platform::abs!("/work"))),
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    #[test]
    fn allowed_commands_are_refused_since_allow_rules_limit_nothing() {
        let driver = GrokDriver::default();
        assert!(!driver.capabilities().allowed_commands);
        for entry in ["git status", "git log *", "echo hello *"] {
            assert_eq!(
                crate::express_allowed_command(&driver, entry),
                AllowedCommandForm::Unsupported,
                "{entry}"
            );
        }
        // Nothing reaches argv either: a supervised run keeps no shell and no allow rule.
        for permission in [PermissionMode::Default, PermissionMode::AcceptEdits] {
            let args = GrokDriver::args(&RunRequest {
                allowed_commands: vec!["git log *".to_owned()],
                ..request(permission)
            });
            assert!(
                !args
                    .iter()
                    .any(|a| a == "--allow" || a.contains("run_terminal"))
            );
        }
    }

    #[test]
    fn each_access_mode_has_its_permission_mode() {
        let mode = |p| {
            let args = GrokDriver::args(&request(p));
            let at = args
                .iter()
                .position(|a| a == "--permission-mode")
                .unwrap_or(0);
            args[at + 1].clone()
        };
        assert_eq!(mode(PermissionMode::Default), "plan");
        assert_eq!(mode(PermissionMode::AcceptEdits), "acceptEdits");
        assert_eq!(mode(PermissionMode::Bypass), "bypassPermissions");
    }

    #[test]
    fn a_prompt_that_looks_like_a_flag_stays_one_value() {
        let args = GrokDriver::args(&RunRequest {
            prompt: "--- name: x".to_owned(),
            append_system_prompt: Some("Be terse.".to_owned()),
            ..request(PermissionMode::Default)
        });
        assert_eq!(args[0], "--single=--- name: x");
        assert_eq!(args.last().map(String::as_str), Some("--rules=Be terse."));
    }

    #[test]
    fn a_fork_resumes_the_old_session_into_the_new_id() {
        let new = Uuid::now_v7();
        let args = GrokDriver::args(&RunRequest {
            session: Session::Fork {
                from: "old".to_owned(),
                new,
            },
            ..request(PermissionMode::Default)
        });
        let tail: Vec<&str> = args.iter().map(String::as_str).collect();
        let new = new.to_string();
        assert!(tail.windows(5).any(|w| w
            == [
                "--resume",
                "old",
                "--fork-session",
                "--session-id",
                new.as_str()
            ]));
    }

    #[test]
    fn a_bad_effort_is_refused() {
        let bad = RunRequest {
            effort: Some("max".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(GrokDriver::default().command(&bad).is_err());
    }

    #[test]
    fn accept_edits_runs_with_only_the_edit_tools() {
        let args = GrokDriver::args(&request(PermissionMode::AcceptEdits));
        let at = args.iter().position(|a| a == "--tools").unwrap_or(0);
        assert_eq!(args[at + 1], EDIT_TOOLS);
        let extra = RunRequest {
            add_dirs: vec![PathBuf::from("/extra")],
            ..request(PermissionMode::Default)
        };
        assert!(GrokDriver::default().command(&extra).is_err());
    }

    #[test]
    fn a_spent_plan_is_a_usage_limit() {
        // grok 1.0.92 on the free tier, as it wrote it (stdout), with the run's cwd scrubbed.
        let line = r#"{"type":"error","message":"You’ve reached your free Grok Build usage limit for now. Get SuperGrok for much higher limits, or try again later: https://grok.com/supergrok?referrer=grok-build","cwd":"<CWD>"}"#;
        let limit = assert_usage_limited(&mut GrokDecoder::default(), &[line]);
        assert_eq!(limit.resets_at, None);
    }

    /// grok 1.0.116 holds two overflow texts (its binary's strings; no overflowing run recorded):
    /// its own, and the xAI API's, passed through. A run that fails ends with `error`.
    #[test]
    fn a_full_context_is_an_overflow() {
        for text in [
            "This conversation is too large for the model's context window. Use /new to start a new session.",
            "This model's maximum prompt length is 131072 but the request contains 537812 tokens.",
        ] {
            let line = serde_json::json!({"type": "error", "message": text}).to_string();
            let message = assert_context_overflow(&mut GrokDecoder::default(), &[&line]);
            assert_eq!(message, text);
        }
    }

    #[test]
    fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
        for text in [
            "You’ve reached your free Grok Build usage limit for now. Get SuperGrok for much higher limits, or try again later",
            "error sending request for url (https://api.x.ai/v1/responses): connection refused",
            "Prompt too long (70000 chars / 70000 bytes; max ~64 KiB)",
        ] {
            let line = serde_json::json!({"type": "error", "message": text}).to_string();
            assert_not_context_overflow(&mut GrokDecoder::default(), &[&line]);
        }
    }

    #[test]
    fn a_turn_cancelled_for_approval_is_an_error_with_the_denial() {
        let mut decoder = GrokDecoder::default();
        let lines = [
            r#"{"type":"tool_call","toolCallId":"c1","toolName":"run_terminal_command","rawInput":{"command":"rm -f x"},"status":"pending","content":[]}"#,
            r#"{"type":"tool_call_update","toolCallId":"c1","status":"failed","content":[{"type":"content","content":{"type":"text","text":"User cancelled the execution for tool `run_terminal_command`"}}]}"#,
            r#"{"type":"end","stopReason":"cancelled","sessionId":"s-1","usage":{"input_tokens":1,"output_tokens":1}}"#,
        ];
        let events: Vec<_> = lines.iter().flat_map(|l| decoder.decode(l)).collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::PermissionDenied { tool, .. } if tool == "run_terminal_command"))
        );
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::Finished { outcome: Outcome::Error { message }, .. } if message.contains("approval"))
        ));
    }

    #[test]
    fn lists_the_commands_of_an_available_commands_line() {
        let line = r#"{"type":"available_commands","commands":["compact","review","hooks-add"],"tools":["x"]}"#;
        let events = crate::Decoder::decode(&mut GrokDecoder::default(), line);
        let [AgentEvent::Commands(commands)] = events.as_slice() else {
            panic!("{events:?}");
        };
        let names: Vec<_> = commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["review"]);
    }
}
