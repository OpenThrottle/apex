//! The Antigravity driver (`agy -p … --output-format stream-json`; `agy acp` for a run that asks the app).
//!
//! agy assigns its own conversation id (`init.conversation_id`), which a later turn resumes with
//! `--conversation <id>`. It has no system-prompt flag, so a system prompt is a prefix of the
//! prompt. Four quirks, all measured, shape the argv:
//!
//! - The prompt is the value of `-p`, and stdin is closed at once: a missing login prints an OAuth
//!   URL and waits for a pasted code, which a closed stdin turns into an immediate failure.
//! - `--add-dir <cwd>` is mandatory. Without it agy has no workspace and writes into
//!   `~/.gemini/antigravity-cli/scratch/`, silently. (`cwd_as_add_dir` puts the working directory
//!   first in `add_dirs`.)
//! - Since agy 1.5.19 a headless run with no saved mode starts in **Auto**, which writes files and
//!   runs sandboxed shell commands without asking. So the default posture is pinned, never left to
//!   the host's settings.
//! - A model id carries its effort (`agy models` lists `gemini-4-hydrogen-high`, `…-low`), and
//!   `--model gemini-4-hydrogen-low --effort high` is refused as a conflict. The base id plus
//!   `--effort` is the combination the composer needs.
//!
//! | Access | argv |
//! | --- | --- |
//! | supervised | `--settings {"agentMode":"","permissions":{"allow":[]}}` (agy's Default mode: a write, a shell command or an MCP call is refused, `result.denied_actions` names it) |
//! | auto-accept edits | `--mode accept-edits` |
//! | full access | `--dangerously-skip-permissions` |
//!
//! A run's allowed commands ([`RunRequest::allowed_commands`], plan 01a2804e) are `command(…)`
//! allow rules ([`AntigravityDriver::allow_rules`]): in supervised inside the pinned settings, in
//! auto-accept edits as a `--settings` of their own. Measured on 1.6.0, a rule matches a command
//! that starts with its words, the bare command included, by whole words (`command(ls)` refused
//! `lsof -v`), and each part of a `&&`, `;`, `|`, `&` or line-break chain is checked on its own (`echo
//! hello && whoami` was refused under `command(echo hello)`). A substitution (`$(…)`, backticks) or
//! a file redirection (`> out.txt`) was refused too. So `x *` is exact and an entry without the
//! trailing ` *` widens to it ([`AgentDriver::native_allowed_command`]).
//!
//! ## Over ACP
//!
//! A run that asks the app ([`acp::asks_the_app`]: supervised or auto-accept edits, with
//! [`RunRequest::permission_prompts`]) runs `agy acp --add-dir <dir>…` instead ([`crate::acp`]),
//! so each shell command, edit or MCP call reaches the app as a permission request, and the app
//! answers one its automation or thread allows. Its mode is set over ACP (`default`, or
//! `accept-edits`) and its model as agy's ACP id, which names the effort
//! (`gemini-4-hydrogen-medium`). A full-access run, and one that cannot ask, keep `agy -p`.
//! Measured on 1.6.1 (plan 01a2804e): `session/request_permission` came for `touch` and agy
//! waited 5 s for the answer, an allow ran it and a reject did not; accept-edits wrote a file
//! unasked and still asked for the shell; a `-p` conversation loads over ACP and an ACP session
//! resumes with `--conversation`, so a thread may move between the two. Unlike `-p`, `agy acp`
//! takes no `--settings`, so a supervised run cannot pin away a host `permissions.allow` rule:
//! a command the user's own settings allow runs unasked, as under Claude Code.
//!
//! agy's own `--mode auto` is not offered: it runs shell commands in a terminal sandbox and asks
//! (a model reviews) before leaving it, which no access mode here means. See [`events`] for the
//! stream model.
//!
//! ## MCP servers
//!
//! A `-p` run cannot take a run's servers ([`RunRequest::mcp`]), so `capabilities().mcp` is false
//! and the runners pass none. Measured on 1.5.25: agy reads servers only from
//! `~/.gemini/config/mcp_config.json` and from plugins under `~/.gemini/config/plugins/` (a
//! workspace's `.agents/plugins.json` may only point inside the repository), there is no flag or
//! env var for either, and `--settings` refuses `mcpServers` ("unknown setting"). The hidden
//! `--gemini_dir` flag moves that file, but with it agy's whole state (sign-in, settings, rules,
//! conversations), and agy expands no `${VAR}` in it, so an HTTP server's secret header would have
//! to be written into the file. `agy acp` does take per-session `mcpServers` (`session/new`), and
//! an `mcp(<server>/<tool>)` allow rule pre-approves a tool in a supervised `-p` run, so a driver
//! over ACP could support them.

pub mod children;
pub mod events;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::time::{SystemTime, UNIX_EPOCH};

use ot_api::domain::{ChatAccess, DriverCapabilities, ModelOption, TokenUsage};
use serde_json::{Value, json};

use self::events::{
    AgentResponse, ErrorMessage, Event, Line, ResultInfo, State, Status, Step, SubagentStep,
    ToolStep, parse_line,
};
use crate::acp::{self, AcpDecoder, AcpRun};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits,
    HostEnv, Install, Open, Outcome, PermissionDecision, PermissionMode, RunRequest, Session,
    SessionIds, SystemPrompt, UsageLimit,
};

/// The `agy` on PATH, or `$OT_AGY_BIN`.
pub const BINARY: Binary = Binary {
    name: "agy",
    aliases: &[],
    override_env: "OT_AGY_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://antigravity.google/",
        commands: &["curl -fsSL https://antigravity.google/cli | bash"],
    },
};

/// What `agy --help` lists is `low|medium|high|xhigh|max`, but the model `agy models` lists
/// (Gemini 4 Hydrogen) refuses `max`: "has no \"max\" effort (available: low, medium, high,
/// xhigh)". Those four are what a run can use.
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
const DEFAULT_EFFORT: &str = "medium";
/// The one model `agy models` lists (1.5.21), as its base id: the four rows it prints are this id
/// plus `-low|-medium|-high|-xhigh`, which the effort picker covers.
const MODEL: &str = "gemini-4-hydrogen";
/// The working directory plus three `--add-dir`s, as for Claude.
const MAX_TARGETS: u32 = 4;
/// `--settings` JSON for a supervised run only: agy's Default agent mode (what `/config` saves as
/// `"agentMode": ""`) and no allow rules. A host's `permissions.allow` (`command(*)`, say) would
/// otherwise approve what supervised must refuse; a later settings layer replaces the list rather
/// than adding to it (measured on 1.5.21: an earlier `command(*)` was refused under this one). Deny
/// rules, which only narrow, are left to the host.
const DEFAULT_MODE_SETTINGS: &str = r#"{"agentMode":"","permissions":{"allow":[]}}"#;

/// Antigravity, run non-interactively with `agy -p … --output-format stream-json`.
#[derive(Clone, Debug)]
pub struct AntigravityDriver {
    /// The executable: `agy` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for AntigravityDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

impl AntigravityDriver {
    /// The argument vector for `request` (already [`RunRequest::adapted`]: the system prompt is
    /// in the prompt and `cwd` leads `add_dirs`), in the order the recordings carry it.
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        let mut args: Vec<String> = ["-p"].map(str::to_owned).to_vec();
        args.push(request.prompt.clone());
        args.extend(["--output-format", "stream-json"].map(str::to_owned));
        for dir in &request.add_dirs {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        match request.permission {
            PermissionMode::Default => {
                let settings = if request.allowed_commands.is_empty() {
                    DEFAULT_MODE_SETTINGS.to_owned()
                } else {
                    json!({
                        "agentMode": "",
                        "permissions": {"allow": Self::allow_rules(&request.allowed_commands)},
                    })
                    .to_string()
                };
                args.extend(["--settings".to_owned(), settings]);
            }
            // No Auto here: `--mode auto` is no review (live tests), so it runs as accept-edits.
            PermissionMode::AcceptEdits | PermissionMode::Auto => {
                args.extend(["--mode".to_owned(), "accept-edits".to_owned()]);
                if !request.allowed_commands.is_empty() {
                    let settings = json!({
                        "permissions": {"allow": Self::allow_rules(&request.allowed_commands)},
                    });
                    args.extend(["--settings".to_owned(), settings.to_string()]);
                }
            }
            PermissionMode::Bypass => args.push("--dangerously-skip-permissions".to_owned()),
        }
        if let Session::Resume(id) = &request.session {
            args.extend(["--conversation".to_owned(), id.clone()]);
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["--effort".to_owned(), effort.clone()]);
        }
        args
    }

    /// One `command(<words>)` allow rule per allowed command (OT's format, plan 01a2804e), the
    /// trailing ` *` dropped: agy matches a rule's words as a prefix of the command anyway.
    ///
    /// These replace the host's own allow list for the run, as a later settings layer does, which
    /// is narrower than the host's list, never wider. Deny rules, which only narrow, stay the
    /// host's.
    #[must_use]
    pub fn allow_rules(allowed: &[String]) -> Vec<String> {
        allowed
            .iter()
            .map(|entry| format!("command({})", entry.strip_suffix(" *").unwrap_or(entry)))
            .collect()
    }

    /// The argument vector of a run over ACP (`request` already [`RunRequest::adapted`]):
    /// `acp` and the run's folders. Mode, model and prompt go over the protocol.
    #[must_use]
    pub fn acp_args(request: &RunRequest) -> Vec<String> {
        let mut args = vec!["acp".to_owned()];
        for dir in &request.add_dirs {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        args
    }

    /// The ACP session's mode for `permission`: agy's own ids.
    #[must_use]
    pub fn acp_mode(permission: PermissionMode) -> &'static str {
        match permission {
            PermissionMode::AcceptEdits | PermissionMode::Auto => "accept-edits",
            PermissionMode::Default | PermissionMode::Bypass => "default",
        }
    }

    /// The ACP model id for `request`: agy's ACP ids name the effort (`gemini-4-hydrogen-medium`),
    /// so the base model and the effort are joined, a model that already names one is kept, and
    /// with neither set the session keeps agy's default.
    #[must_use]
    pub fn acp_model(request: &RunRequest) -> Option<String> {
        let effort = request.effort.as_deref();
        match (request.model.as_deref(), effort) {
            (None, None) => None,
            (Some(model), _)
                if EFFORTS
                    .iter()
                    .any(|e| model.strip_suffix(&format!("-{e}")).is_some()) =>
            {
                Some(model.to_owned())
            }
            (model, effort) => Some(format!(
                "{}-{}",
                model.unwrap_or(MODEL),
                effort.unwrap_or(DEFAULT_EFFORT)
            )),
        }
    }
}

impl AgentDriver for AntigravityDriver {
    /// agy matches a `command(…)` rule as a prefix ([`AntigravityDriver::allow_rules`]), so `x *`
    /// is exact and `x` widens to `x *`. An entry agy would read as something other than literal
    /// words is refused: one starting `regex:` (a regular-expression rule) or holding a
    /// parenthesis, which would end or nest the rule's `command(…)`.
    fn native_allowed_command(&self, entry: &str) -> AllowedCommandForm {
        if entry.starts_with("regex:") || entry.contains(['(', ')']) {
            AllowedCommandForm::Unsupported
        } else if entry.ends_with(" *") {
            AllowedCommandForm::Exact
        } else {
            AllowedCommandForm::Widened {
                effective: format!("{entry} *"),
            }
        }
    }

    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Antigravity".to_owned(),
            // `agy models` (1.5.21). It takes about 3 s and needs the network, so this is a
            // snapshot. Its default is not marked in the listing; the base model is the only one.
            models: vec![ModelOption {
                id: MODEL.to_owned(),
                name: "Gemini 4 Hydrogen".to_owned(),
                is_default: true,
                context_window: None,
                removed: false,
            }],
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: DEFAULT_EFFORT.to_owned(),
            access_modes: ChatAccess::WITHOUT_AUTO.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            // No forked session is built for this CLI yet, so `chat.fork` refuses its chats.
            fork: false,
            // Over ACP (plan 01a2804e, PR3), live-tested on 1.6.1: see the module docs.
            permission_prompts: true,
            steer: true,
            native_compact: false,
            // The app answers a request its automation allows (over ACP); live-tested on 1.6.0 and
            // 1.6.1 (plan 01a2804e): see the module docs.
            allowed_commands: true,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: true,
            native_subagents: true,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    /// `agy -p` is reported to print nothing and never end on Windows, last on 1.4.10
    /// (google-antigravity/antigravity-cli#318). Lift this once a run there has been seen to end
    /// (docs/windows.md).
    fn unavailable(&self) -> Option<String> {
        cfg!(windows).then(|| {
            "Antigravity's CLI hangs on Windows when a program runs it, so OpenThrottle does not \
             start it there"
                .to_owned()
        })
    }

    /// Every run on Windows, which [`Self::unsupported_version`] then refuses.
    fn version_gated(&self) -> bool {
        cfg!(windows)
    }

    fn unsupported_version(&self, _version: &str) -> Option<String> {
        self.unavailable()
    }

    fn unreadable_version(&self) -> Option<String> {
        self.unavailable()
    }

    /// agy assigns its own conversation id, has no system-prompt flag, needs the working directory
    /// as an `--add-dir` to write there, and waits on stdin for an OAuth code unless it is closed.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            system_prompt: SystemPrompt::PromptPrefix,
            cwd_as_add_dir: true,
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
        let request = &request.adapted(&self.traits());
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "agy has no effort {effort:?}; use one of {EFFORTS:?}"
            ));
        }
        // A listed model id with its effort in the name (`gemini-4-hydrogen-low`) conflicts with a
        // different `--effort`; refuse it here instead of failing after the CLI starts.
        if let (Some(model), Some(effort)) = (&request.model, &request.effort)
            && let Some(named) = EFFORTS
                .iter()
                .find(|e| model.strip_suffix(&format!("-{e}")).is_some())
            && named != effort
        {
            return Err(format!(
                "agy model {model:?} already names its effort ({named}), which conflicts with {effort:?}; use {MODEL:?}"
            ));
        }
        let args = if acp::asks_the_app(request) {
            AcpRun::from_request(request)?;
            Self::acp_args(request)
        } else {
            // Headless has no flag for a picture: the agent opens it by path.
            Self::args(&request.clone().with_image_paths().with_image_dirs())
        };
        Ok(CommandSpec {
            program: self.program.clone(),
            args: args.into_iter().map(OsString::from).collect(),
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    /// A run that asks the app goes over ACP ([`acp::asks_the_app`]).
    /// Only a run over ACP takes a message while it runs: the headless one reads nothing.
    fn steers_run(&self, access: PermissionMode, unattended: bool) -> bool {
        !unattended && !matches!(access, PermissionMode::Bypass | PermissionMode::Auto)
    }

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

    fn run_decoder(&self, request: &RunRequest, spec: &CommandSpec) -> Box<dyn Decoder> {
        if acp::asks_the_app(request)
            && let Ok(mut run) = AcpRun::from_request(request)
        {
            run.mode = Some(Self::acp_mode(request.permission).to_owned());
            run.model = Self::acp_model(request);
            run.steer = request.steerable;
            return Box::new(Self::acp_decoder(run, gemini_home()));
        }
        self.decoder_for(spec)
    }

    fn account_source(&self) -> crate::AccountSource {
        crate::AccountSource::GoogleAccounts
    }

    /// A key or service-account login; an OAuth login is found through `HOME` (`~/.gemini`).
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &[
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
                "GOOGLE_APPLICATION_CREDENTIALS",
                "GOOGLE_CLOUD_PROJECT",
            ],
            prefixes: &[],
        }
    }

    /// A headless run's decoder reads agy's own subagents from their transcripts under
    /// `~/.gemini` ([`children`]).
    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(AntigravityDecoder::with_children(gemini_home()))
    }
}

/// `~/.gemini`, where agy keeps its conversations.
fn gemini_home() -> Option<std::path::PathBuf> {
    ot_platform::home_dir().map(|home| home.join(".gemini"))
}

impl AntigravityDriver {
    /// The decoder of a run over ACP, which reports agy's own subagents with the transcripts
    /// under the Gemini home `gemini` ([`children::AcpChildren`]).
    #[must_use]
    pub fn acp_decoder(run: AcpRun, gemini: Option<std::path::PathBuf>) -> AcpDecoder {
        let decoder = AcpDecoder::new(run);
        match gemini {
            Some(gemini) => decoder.with_subagents(Box::new(children::AcpChildren {
                transcripts: children::Transcripts::new(&gemini),
            })),
            None => decoder,
        }
    }
}

/// Decodes one agy run.
#[derive(Debug, Default)]
pub struct AntigravityDecoder {
    /// The `result` was already turned into a `Finished`.
    finished: bool,
    /// Tool steps whose `ToolCall` was sent, so a terminal step without a start still gets one.
    opened: HashSet<u64>,
    /// The tool's name by step: the `DONE` step repeats it, but a bare one should not lose it.
    tool_names: HashMap<u64, String>,
    /// The text of each `agent_response` step so far (deltas, joined), until the step ends.
    text: BTreeMap<u64, String>,
    /// A `Text` was sent for some step.
    sent_text: bool,
    /// The usage of the latest model call that reported one.
    last_call_usage: Option<TokenUsage>,
    /// A `PermissionDenied` was sent for a refused tool step.
    sent_denial: bool,
    /// The latest `error_message` step's text, for a `result` that gives none.
    step_error: Option<String>,
    /// agy's own subagents ([`children`]).
    children: crate::subagents::Children,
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
            tracing::warn!(%tag, %error, "agy stream-json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Whether agy's own refusal text is a permission denial: `permission check failed for … user
/// denied permission for …`, followed by an instruction to the model.
fn is_permission_denial(message: &str) -> bool {
    let text = message.to_lowercase();
    text.contains("permission check failed") || text.contains("user denied permission")
}

/// Whether `text` says the account's quota is spent. agy passes the model API's own wording
/// through (Google AI Pro and Ultra plans meter by quota that refreshes on a schedule): "You have
/// exhausted your capacity on this model. Your quota will reset after 3h45m12s." (and "exhausted
/// your quota"), a bare `RESOURCE_EXHAUSTED` (HTTP 429), and the enterprise "prepaid balance" and
/// spend-cap stops. A transient per-minute limit or `MODEL_CAPACITY_EXHAUSTED` is retried inside
/// agy (up to 4 minutes), so it is not a usage limit.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "exhausted your quota",
        "exhausted your capacity",
        "resource_exhausted",
        "quota will reset",
        "reached your quota",
        "reached your usage limit",
        "weekly quota",
        "quota exceeded",
        "prepaid balance is insufficient",
        "spend cap",
        "spend-cap",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// The seconds until the quota lifts, from "reset after 3h45m12s" / "resets in 2d 5h" style text.
fn reset_after_seconds(text: &str) -> Option<i64> {
    let lower = text.to_lowercase();
    let at = ["resets after", "reset after", "resets in", "reset in"]
        .iter()
        .filter_map(|marker| lower.find(marker).map(|at| at + marker.len()))
        .min()?;
    let mut seconds: i64 = 0;
    let mut digits = String::new();
    let mut found = false;
    for c in lower[at..].chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c.is_whitespace() && (digits.is_empty() || found) {
            // Between "3h" and "45m", or before the first number.
        } else {
            let unit = match c {
                'd' => 86_400,
                'h' => 3_600,
                'm' => 60,
                's' => 1,
                _ => break,
            };
            let Ok(n) = digits.parse::<i64>() else { break };
            seconds = seconds.saturating_add(n.saturating_mul(unit));
            digits.clear();
            found = true;
        }
    }
    found.then_some(seconds)
}

/// The window a limit message names, when it does.
fn window_of(text: &str) -> Option<String> {
    let text = text.to_lowercase();
    ["weekly", "daily", "hourly"]
        .iter()
        .find(|w| text.contains(*w))
        .map(|w| (*w).to_owned())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl AntigravityDecoder {
    /// A decoder that reports agy's own subagents from the transcripts under the Gemini home
    /// `gemini` (`~/.gemini`, [`children`]); with `None`, none.
    #[must_use]
    pub fn with_children(gemini: Option<std::path::PathBuf>) -> Self {
        let source = gemini.map(|gemini| {
            Box::new(children::Transcripts::new(&gemini)) as Box<dyn crate::subagents::ChildSource>
        });
        Self {
            children: crate::subagents::Children::new(source),
            ..Self::default()
        }
    }

    /// An `invoke_subagent` step: a call in the run's timeline, and each subagent it names.
    fn subagent(&mut self, step: SubagentStep) -> Vec<AgentEvent> {
        let index = step.step_index;
        let id = index.to_string();
        let mut events = Vec::new();
        if self.opened.insert(index) {
            let name = step
                .tool_name
                .clone()
                .unwrap_or_else(|| "invoke_subagent".to_owned());
            self.tool_names.insert(index, name.clone());
            let subagents: Vec<Value> = step
                .subagent_info
                .subagents
                .iter()
                .map(|s| json!({ "role": s.role, "prompt": s.initial_prompt }))
                .collect();
            events.push(AgentEvent::ToolCall {
                id: id.clone(),
                name,
                input: json!({ "subagents": subagents }),
            });
        }
        for child in &step.subagent_info.subagents {
            if let Some(conversation) = child.conversation_id.as_deref() {
                self.children.want(
                    conversation,
                    Some(id.clone()),
                    child.role.clone(),
                    child.initial_prompt.clone(),
                );
            }
        }
        match step.state {
            Open::Known(State::Active) => {}
            state => {
                self.children.poll(&mut events);
                let roles: Vec<&str> = step
                    .subagent_info
                    .subagents
                    .iter()
                    .filter_map(|s| s.role.as_deref())
                    .collect();
                events.push(AgentEvent::ToolResult {
                    id,
                    output: format!("Started {}", roles.join(", ")),
                    is_error: matches!(state, Open::Known(State::Error)),
                });
            }
        }
        events
    }

    fn step(&mut self, step: Open<Step>) -> Vec<AgentEvent> {
        let step = match step {
            Open::Known(step) => step,
            Open::Unknown(raw) => return vec![unknown_or_malformed::<Step>("unknown/step", &raw)],
        };
        match step {
            Step::UserInput(raw) => vec![other("step/user_input", raw)],
            // A subagent's message back is one: it has news.
            Step::SystemMessage(raw) => {
                let mut events = Vec::new();
                self.children.poll(&mut events);
                events.push(other("step/system_message", raw));
                events
            }
            Step::Subagent(step) => self.subagent(step),
            Step::ErrorMessage(error) => self.error_message(error),
            Step::AgentResponse(response) => self.agent_response(response),
            Step::Tool(tool) => self.tool(tool),
        }
    }

    fn error_message(&mut self, error: ErrorMessage) -> Vec<AgentEvent> {
        if let Some(message) = &error.message {
            let text = text_of(message);
            if !text.trim().is_empty() {
                self.step_error = Some(text);
            }
        }
        vec![other("step/error_message", error)]
    }

    fn agent_response(&mut self, response: AgentResponse) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if let Some(delta) = response.text_delta.filter(|d| !d.is_empty()) {
            self.text
                .entry(response.step_index)
                .or_default()
                .push_str(&delta);
            events.push(AgentEvent::TextDelta(delta));
        }
        let terminal = matches!(&response.state, Open::Known(state) if state.is_terminal())
            || matches!(&response.state, Open::Unknown(_));
        if terminal {
            if let Some(usage) = &response.usage {
                self.last_call_usage = Some(TokenUsage::from(usage));
            }
            if let Some(text) = self.text.remove(&response.step_index) {
                let text = text.trim_end();
                if !text.is_empty() {
                    self.sent_text = true;
                    events.push(AgentEvent::Text(text.to_owned()));
                }
            }
        }
        events
    }

    fn tool(&mut self, tool: ToolStep) -> Vec<AgentEvent> {
        let index = tool.step_index;
        let info = tool.tool_info.unwrap_or_default();
        if let Some(name) = tool.tool_name.clone().or_else(|| info.name.clone()) {
            self.tool_names.insert(index, name);
        }
        let name = self
            .tool_names
            .get(&index)
            .cloned()
            .unwrap_or_else(|| "unknown".to_owned());
        let id = index.to_string();
        let mut events = Vec::new();
        if self.opened.insert(index) {
            let input = if info.parameters.is_null() {
                json!({})
            } else {
                info.parameters.clone()
            };
            events.push(AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input,
            });
        }
        match tool.state {
            Open::Known(State::Active) => {}
            // A state the model does not know on a step that carries an outcome is judged by it.
            Open::Known(State::Done) | Open::Unknown(_) | Open::Known(State::Error) => {
                let failed = matches!(tool.state, Open::Known(State::Error));
                if let Some(error) = info.error.filter(|_| failed) {
                    if is_permission_denial(&error.message) {
                        self.sent_denial = true;
                        events.push(AgentEvent::ToolResult {
                            id,
                            output: error.message.clone(),
                            is_error: true,
                        });
                        events.push(AgentEvent::PermissionDenied {
                            tool: name,
                            message: error.message.lines().next().unwrap_or_default().to_owned(),
                        });
                    } else {
                        events.push(AgentEvent::ToolResult {
                            id,
                            output: error.message,
                            is_error: true,
                        });
                    }
                } else {
                    events.push(AgentEvent::ToolResult {
                        id,
                        output: info.output.as_ref().map(text_of).unwrap_or_default(),
                        is_error: failed,
                    });
                }
            }
        }
        events
    }

    /// The `result`: one `Finished`, once.
    fn result(&mut self, result: ResultInfo, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("result/after_finished", raw)];
        }
        self.finished = true;
        let mut events = Vec::new();
        // What the children recorded before the run ended goes before its end.
        self.children.poll(&mut events);
        // Text of a step the run ended inside of (an interrupt), or the whole answer when no step
        // streamed any (the non-streaming fallback): the result holds it.
        for text in std::mem::take(&mut self.text).into_values() {
            let text = text.trim_end();
            if !text.is_empty() {
                self.sent_text = true;
                events.push(AgentEvent::Text(text.to_owned()));
            }
        }
        let answer = result.response.trim_end();
        if !self.sent_text && !answer.is_empty() {
            events.push(AgentEvent::Text(answer.to_owned()));
        }
        // A refusal that no tool step reported (a refused call that came back `DONE`).
        if !self.sent_denial {
            events.extend(result.denied_actions.iter().map(|denied| {
                AgentEvent::PermissionDenied {
                    tool: denied.action.clone(),
                    message: format!(
                        "{} was refused: headless mode cannot ask for permission",
                        denied.display_name.as_deref().unwrap_or(&denied.action)
                    ),
                }
            }));
        }
        let succeeded = matches!(result.status, Open::Known(Status::Success));
        let usage = result.usage.as_ref().map(TokenUsage::from);
        let outcome = if succeeded {
            Outcome::Success
        } else {
            let message = result
                .error
                .clone()
                .filter(|e| !e.trim().is_empty())
                .or_else(|| self.step_error.clone())
                .or_else(|| result.finished_reason.clone())
                .unwrap_or_default();
            if is_usage_limit(&message) {
                Outcome::UsageLimited(UsageLimit {
                    window: window_of(&message),
                    resets_at: reset_after_seconds(&message).map(|s| unix_now().saturating_add(s)),
                })
            } else if message.is_empty() {
                Outcome::Error {
                    message: "antigravity reported an error".to_owned(),
                }
            } else if self
                .step_error
                .as_deref()
                .is_some_and(crate::driver::is_context_overflow)
            {
                // The result's own error can be a bare summary of the step that failed.
                Outcome::ContextOverflow { message }
            } else {
                crate::driver::error_outcome(message)
            }
        };
        events.push(AgentEvent::Finished {
            result: (succeeded && !answer.is_empty()).then(|| answer.to_owned()),
            outcome,
            cost_usd: None,
            turns: None,
            usage: if succeeded { usage } else { None },
            last_call_usage: if succeeded {
                self.last_call_usage.take()
            } else {
                None
            },
            context_window: None,
        });
        events
    }
}

impl Decoder for AntigravityDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if !self.finished {
            self.children.poll_due(&mut events);
        }
        events.extend(self.decode_line(line));
        events
    }
}

impl AntigravityDecoder {
    fn decode_line(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => {
                    vec![unknown_or_malformed::<Event>("unknown/event", &raw)]
                }
                Open::Known(event) => {
                    let raw = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                    match event {
                        Event::Init {
                            conversation_id,
                            init,
                        } => vec![AgentEvent::SessionStarted {
                            session_id: conversation_id,
                            model: init.model,
                        }],
                        Event::StepUpdate { step_update } => self.step(step_update),
                        Event::Result { result } => self.result(result, &raw),
                    }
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
    use crate::testing::{
        assert_context_overflow, assert_not_context_overflow, assert_usage_limited,
    };

    fn driver() -> AntigravityDriver {
        AntigravityDriver {
            program: "agy".into(),
        }
    }

    fn argv(request: &RunRequest) -> Vec<String> {
        driver()
            .command(request)
            .expect("a valid request")
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn request() -> RunRequest {
        RunRequest {
            cwd: Some(crate::testing::work_dir()),
            ..RunRequest::new("Reply with exactly: pong", Uuid::nil())
        }
    }

    fn decode_all(lines: &[&str]) -> Vec<AgentEvent> {
        let mut decoder = AntigravityDecoder::default();
        lines.iter().flat_map(|line| decoder.decode(line)).collect()
    }

    fn finished(events: &[AgentEvent]) -> Vec<&AgentEvent> {
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Finished { .. }))
            .collect()
    }

    #[test]
    fn a_new_default_turn_pins_agys_default_mode_and_adds_the_cwd() {
        assert_eq!(
            argv(&request()),
            [
                "-p",
                "Reply with exactly: pong",
                "--output-format",
                "stream-json",
                "--add-dir",
                ot_platform::abs!("/work"),
                "--settings",
                r#"{"agentMode":"","permissions":{"allow":[]}}"#
            ]
        );
    }

    #[test]
    fn access_modes_map_to_flags() {
        let accept = RunRequest {
            permission: PermissionMode::AcceptEdits,
            ..request()
        };
        assert_eq!(argv(&accept)[6..], ["--mode", "accept-edits"]);
        let bypass = RunRequest {
            permission: PermissionMode::Bypass,
            ..request()
        };
        assert_eq!(argv(&bypass)[6..], ["--dangerously-skip-permissions"]);
    }

    #[test]
    fn resume_model_and_effort_follow_the_mode() {
        let r = RunRequest {
            session: Session::Resume("c-1".to_owned()),
            model: Some(MODEL.to_owned()),
            effort: Some("high".to_owned()),
            permission: PermissionMode::AcceptEdits,
            ..request()
        };
        assert_eq!(
            argv(&r)[6..],
            [
                "--mode",
                "accept-edits",
                "--conversation",
                "c-1",
                "--model",
                MODEL,
                "--effort",
                "high"
            ]
        );
    }

    #[test]
    fn the_prompt_is_the_value_of_p_even_when_it_looks_like_a_flag() {
        let r = RunRequest {
            cwd: Some(crate::testing::work_dir()),
            ..RunRequest::new("--help", Uuid::nil())
        };
        assert_eq!(argv(&r)[..2], ["-p", "--help"]);
    }

    #[test]
    fn the_system_prompt_is_a_prefix_of_the_prompt() {
        let r = RunRequest {
            append_system_prompt: Some("Be terse.".to_owned()),
            add_dirs: vec![PathBuf::from("/extra")],
            ..request()
        };
        let args = argv(&r);
        assert_eq!(args[1], "Be terse.\n\nReply with exactly: pong");
        assert_eq!(
            args[4..8],
            [
                "--add-dir",
                ot_platform::abs!("/work"),
                "--add-dir",
                "/extra"
            ]
        );
        assert!(!args.iter().any(|a| a.contains("system-prompt")));
    }

    #[test]
    fn identity_and_traits() {
        assert_eq!(driver().id(), "antigravity");
        let traits = driver().traits();
        assert_eq!(traits.session_ids, SessionIds::Assigned);
        assert!(traits.cwd_as_add_dir && traits.close_stdin);
        assert_eq!(
            driver().command(&request()).map(|c| c.program),
            Ok("agy".into())
        );
    }

    #[test]
    fn a_bad_effort_or_a_conflicting_model_is_refused_and_every_listed_effort_accepted() {
        let bad = RunRequest {
            effort: Some("max".to_owned()),
            ..request()
        };
        assert!(driver().command(&bad).is_err());
        for effort in EFFORTS {
            let ok = RunRequest {
                effort: Some((*effort).to_owned()),
                ..request()
            };
            assert!(driver().command(&ok).is_ok(), "{effort}");
        }
        // A model id that names its effort conflicts with another one, and agrees with its own.
        let conflict = RunRequest {
            model: Some("gemini-4-hydrogen-low".to_owned()),
            effort: Some("high".to_owned()),
            ..request()
        };
        assert!(driver().command(&conflict).is_err());
        let same = RunRequest {
            effort: Some("low".to_owned()),
            ..conflict
        };
        assert!(driver().command(&same).is_ok());
    }

    #[test]
    fn allowed_commands_are_command_rules_in_supervised_and_accept_edits() -> anyhow::Result<()> {
        let allowed = vec!["git log *".to_owned(), "echo \"hi\"".to_owned()];
        let with = |permission| RunRequest {
            permission,
            allowed_commands: allowed.clone(),
            ..request()
        };
        let rules = json!(["command(git log)", "command(echo \"hi\")"]);
        let supervised = argv(&with(PermissionMode::Default));
        assert_eq!(supervised[6], "--settings");
        let settings: Value = serde_json::from_str(&supervised[7])?;
        assert_eq!(
            settings,
            json!({"agentMode": "", "permissions": {"allow": rules}})
        );
        let accept = argv(&with(PermissionMode::AcceptEdits));
        assert_eq!(accept[6..9], ["--mode", "accept-edits", "--settings"]);
        let settings: Value = serde_json::from_str(&accept[9])?;
        assert_eq!(settings, json!({"permissions": {"allow": rules}}));
        // Full access allows every command already.
        assert_eq!(
            argv(&with(PermissionMode::Bypass))[6..],
            ["--dangerously-skip-permissions"]
        );
        Ok(())
    }

    #[test]
    fn an_entry_without_a_trailing_star_widens_and_a_rule_like_one_is_refused() {
        let driver = driver();
        assert!(driver.capabilities().allowed_commands);
        assert_eq!(
            crate::express_allowed_command(&driver, "git log *"),
            AllowedCommandForm::Exact
        );
        assert_eq!(
            driver.native_allowed_command("git status"),
            AllowedCommandForm::Widened {
                effective: "git status *".to_owned()
            }
        );
        // agy asks the app, which enforces the list exactly: the widened rule is never shown.
        assert_eq!(
            crate::express_allowed_command(&driver, "git status"),
            AllowedCommandForm::Exact
        );
        for entry in ["regex:git *", "echo a)", "echo (a"] {
            assert_eq!(
                driver.native_allowed_command(entry),
                AllowedCommandForm::Unsupported,
                "{entry}"
            );
        }
    }

    #[test]
    fn a_run_that_asks_the_app_goes_over_acp_and_full_access_stays_headless() {
        let driver = driver();
        let with = |permission| RunRequest {
            permission,
            permission_prompts: true,
            allowed_commands: vec!["git log *".to_owned()],
            add_dirs: vec![PathBuf::from("/extra")],
            ..request()
        };
        let supervised = with(PermissionMode::Default);
        assert!(driver.duplex_for(&supervised));
        assert_eq!(driver.stdin_prelude(&supervised), acp::prelude());
        let cwd = supervised.cwd.clone().expect("a cwd");
        assert_eq!(
            argv(&supervised),
            [
                "acp".to_owned(),
                "--add-dir".to_owned(),
                cwd.display().to_string(),
                "--add-dir".to_owned(),
                "/extra".to_owned(),
            ]
        );
        assert!(driver.duplex_for(&with(PermissionMode::AcceptEdits)));
        let full = with(PermissionMode::Bypass);
        assert!(!driver.duplex_for(&full));
        assert!(driver.stdin_prelude(&full).is_empty());
        assert_eq!(argv(&full)[0], "-p");
        let unasked = RunRequest {
            permission_prompts: false,
            ..supervised
        };
        assert!(!driver.duplex_for(&unasked));
        assert_eq!(argv(&unasked)[0], "-p");
    }

    #[test]
    fn the_acp_mode_and_model_name_agy_s_own_ids() {
        assert_eq!(
            AntigravityDriver::acp_mode(PermissionMode::Default),
            "default"
        );
        assert_eq!(
            AntigravityDriver::acp_mode(PermissionMode::AcceptEdits),
            "accept-edits"
        );
        let model = |model: Option<&str>, effort: Option<&str>| {
            AntigravityDriver::acp_model(&RunRequest {
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                ..request()
            })
        };
        assert_eq!(model(None, None), None);
        assert_eq!(
            model(Some("gemini-4-hydrogen"), Some("low")).as_deref(),
            Some("gemini-4-hydrogen-low")
        );
        assert_eq!(
            model(Some("gemini-helium"), None).as_deref(),
            Some("gemini-helium-medium")
        );
        assert_eq!(
            model(None, Some("xhigh")).as_deref(),
            Some("gemini-4-hydrogen-xhigh")
        );
        assert_eq!(
            model(Some("gemini-4-hydrogen-high"), Some("high")).as_deref(),
            Some("gemini-4-hydrogen-high")
        );
    }

    #[test]
    fn capabilities_are_self_consistent() {
        let caps = AntigravityDriver::default().capabilities();
        assert_eq!(caps.id, "antigravity");
        assert!(caps.efforts.contains(&caps.default_effort));
        assert_eq!(caps.models.iter().filter(|m| m.is_default).count(), 1);
        assert_eq!(caps.access_modes, ChatAccess::WITHOUT_AUTO);
        assert_eq!(caps.max_targets, 4);
        assert!(caps.target_required);
    }

    #[test]
    fn the_host_login_variables_are_passed() {
        assert_eq!(
            driver().host_env().keys,
            [
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
                "GOOGLE_APPLICATION_CREDENTIALS",
                "GOOGLE_CLOUD_PROJECT"
            ]
        );
    }

    #[test]
    fn a_text_turn_streams_deltas_then_one_text_and_usage_from_the_result() {
        let events = decode_all(&[
            r#"{"event":"init","conversation_id":"c-1","init":{"cwd":"/w","permission_mode":"request-review","tools":["run_command"]}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"po"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"ng"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":2.8,"usage":{"input_tokens":10833,"output_tokens":24,"thinking_tokens":22,"cache_read_tokens":5,"total_tokens":10857}}}"#,
            r#"{"event":"result","result":{"conversation_id":"c-1","status":"SUCCESS","response":"pong\n","num_turns":1,"usage":{"input_tokens":10833,"output_tokens":24,"thinking_tokens":22,"cache_read_tokens":5,"total_tokens":10857}}}"#,
        ]);
        assert!(matches!(
            &events[0],
            AgentEvent::SessionStarted { session_id, model: None } if session_id == "c-1"
        ));
        assert!(matches!(&events[1], AgentEvent::Other { kind, .. } if kind == "step/user_input"));
        assert_eq!(events[2], AgentEvent::TextDelta("po".to_owned()));
        assert_eq!(events[3], AgentEvent::TextDelta("ng".to_owned()));
        assert_eq!(events[4], AgentEvent::TextDelta("\n".to_owned()));
        assert_eq!(events[5], AgentEvent::Text("pong".to_owned()));
        let usage = TokenUsage {
            input: 10_833,
            output: 24,
            cache_read: 5,
            cache_creation: 0,
        };
        assert_eq!(
            events[6],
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
        assert_eq!(events.len(), 7);
    }

    #[test]
    fn a_tool_is_a_call_then_a_result_and_the_last_call_is_the_last_model_call() {
        let events = decode_all(&[
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","usage":{"input_tokens":100,"output_tokens":9}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"},"output":"a.txt\n"}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"/w/o"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"agent_response","text_delta":"ok","usage":{"input_tokens":30,"output_tokens":3,"cache_read_tokens":90}}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"ok","usage":{"input_tokens":130,"output_tokens":12,"cache_read_tokens":90}}}"#,
        ]);
        assert_eq!(
            events[0],
            AgentEvent::ToolCall {
                id: "2".to_owned(),
                name: "run_command".to_owned(),
                input: json!({"CommandLine": "ls"}),
            }
        );
        assert_eq!(
            events[1],
            AgentEvent::ToolResult {
                id: "2".to_owned(),
                output: "a.txt\n".to_owned(),
                is_error: false,
            }
        );
        // A write reports no output: an empty result, not an error.
        assert!(matches!(&events[2], AgentEvent::ToolCall { name, .. } if name == "write_file"));
        assert_eq!(
            events[3],
            AgentEvent::ToolResult {
                id: "3".to_owned(),
                output: String::new(),
                is_error: false,
            }
        );
        let last = TokenUsage {
            input: 30,
            output: 3,
            cache_read: 90,
            cache_creation: 0,
        };
        assert!(matches!(
            finished(&events)[0],
            AgentEvent::Finished { last_call_usage: Some(l), usage: Some(u), .. }
                if *l == last && u.input == 130
        ));
    }

    #[test]
    fn a_refused_tool_is_an_error_result_and_a_permission_denied() {
        let events = decode_all(&[
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"/w/out.txt"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ERROR","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"/w/out.txt"},"error":{"type":"TOOL_ERROR","message":"permission check failed for write_file \"/w/out.txt\": user denied permission for write_file(/w/out.txt)\nDo not attempt to circumvent this denial."}}}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"","usage":{"input_tokens":1,"output_tokens":1},"denied_actions":[{"action":"write_file","display_name":"WriteFile"}]}}"#,
        ]);
        assert!(matches!(&events[0], AgentEvent::ToolCall { .. }));
        assert!(matches!(
            &events[1],
            AgentEvent::ToolResult { is_error: true, output, .. } if output.contains("Do not attempt")
        ));
        // One denial: the step's, not the result's again.
        let denials: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
            .collect();
        assert_eq!(denials.len(), 1);
        assert!(matches!(
            denials[0],
            AgentEvent::PermissionDenied { tool, message }
                if tool == "write_file" && !message.contains('\n') && message.starts_with("permission check failed")
        ));
        // Success with no answer: the turn ended on the refusal.
        assert!(matches!(
            finished(&events)[0],
            AgentEvent::Finished {
                outcome: Outcome::Success,
                result: None,
                ..
            }
        ));
    }

    #[test]
    fn a_refusal_only_the_result_reports_is_still_a_permission_denied() {
        let events = decode_all(&[
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{}}}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"mcp","display_name":"McpTool"}]}}"#,
        ]);
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::PermissionDenied { tool, message } if tool == "mcp" && message.contains("McpTool")
        )));
    }

    #[test]
    fn a_failed_tool_step_is_an_error_result_without_ending_the_run() {
        let events = decode_all(&[
            r#"{"event":"step_update","step_update":{"step_index":4,"state":"ERROR","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/m"},"error":{"type":"TOOL_ERROR","message":"file does not exist"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":6,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/ok"},"output":"1 lines, 2 bytes"}}}"#,
        ]);
        assert!(matches!(
            &events[1],
            AgentEvent::ToolResult { is_error: true, output, .. } if output == "file does not exist"
        ));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
        );
        assert!(finished(&events).is_empty());
        assert!(matches!(
            &events[3],
            AgentEvent::ToolResult { is_error: false, output, .. } if output == "1 lines, 2 bytes"
        ));
    }

    #[test]
    fn an_error_result_is_an_error_outcome() {
        let events = decode_all(&[
            r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"invalid model selection (--model \"x\")","finished_reason":"error","usage":{"input_tokens":0,"output_tokens":0}}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"late"}}"#,
        ]);
        assert_eq!(finished(&events).len(), 1);
        assert!(matches!(
            finished(&events)[0],
            AgentEvent::Finished { outcome: Outcome::Error { message }, usage: None, result: None, .. }
                if message.starts_with("invalid model selection")
        ));
        assert!(
            matches!(events.last(), Some(AgentEvent::Other { kind, .. }) if kind == "result/after_finished")
        );
        // Error with no text falls back to the finish reason.
        let interrupted = decode_all(&[
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"1\n2\n"}}"#,
            r#"{"event":"result","result":{"status":"ERROR","response":"1\n2\n","finished_reason":"interrupted"}}"#,
        ]);
        // The step it ended inside of is kept as text, once.
        assert_eq!(
            interrupted
                .iter()
                .filter(|e| matches!(e, AgentEvent::Text(_)))
                .count(),
            1
        );
        assert!(matches!(
            finished(&interrupted)[0],
            AgentEvent::Finished { outcome: Outcome::Error { message }, .. } if message == "interrupted"
        ));
    }

    #[test]
    fn the_answer_comes_from_the_result_when_no_step_streamed_it() {
        let events = decode_all(&[
            r#"{"event":"result","result":{"status":"SUCCESS","response":"hi there\n","usage":{"input_tokens":1,"output_tokens":1}}}"#,
        ]);
        assert_eq!(events[0], AgentEvent::Text("hi there".to_owned()));
        assert!(matches!(
            &events[1],
            AgentEvent::Finished { result: Some(r), .. } if r == "hi there"
        ));
    }

    /// The shape is the documented one (a `result` with `status: "ERROR"` and the API's own
    /// message in `error`); the wording is the Gemini API's ("You have exhausted your capacity on
    /// this model. Your quota will reset after …"), which agy passes through, plus the strings in
    /// agy 1.5.21's binary and changelog (`RESOURCE_EXHAUSTED`, "exhausted your quota on this
    /// model", the prepaid-balance stop). No usage-limit run could be recorded, so the lines are
    /// written by hand.
    #[test]
    fn a_google_ai_plan_quota_stop_is_usage_limited() {
        let message =
            "You have exhausted your capacity on this model. Your quota will reset after 3h45m12s.";
        let result = json!({"event": "result", "result": {"conversation_id": "c", "status": "ERROR", "response": "", "error": message, "finished_reason": "error"}}).to_string();
        let before = unix_now();
        let limit = assert_usage_limited(
            &mut AntigravityDecoder::default(),
            &[
                r#"{"event":"init","conversation_id":"c","init":{}}"#,
                &result,
            ],
        );
        assert_eq!(limit.window, None);
        let resets = limit.resets_at.expect("the reset time is read");
        assert!(
            resets >= before + 13_512 && resets <= unix_now() + 13_512,
            "{resets}"
        );

        for text in [
            "You have exhausted your quota on this model.",
            "RESOURCE_EXHAUSTED: 429 Too Many Requests",
            "Weekly quota reached. Your quota will reset in 2d 5h.",
            "Your organization's prepaid balance is insufficient. Contact your administrator to add funds.",
        ] {
            let result = json!({"event": "result", "result": {"status": "ERROR", "error": text}})
                .to_string();
            assert_usage_limited(&mut AntigravityDecoder::default(), &[&result]);
        }
        // The window and a long reset.
        let result = json!({"event": "result", "result": {"status": "ERROR", "error": "Weekly quota reached. Your quota will reset in 2d 5h."}}).to_string();
        let limit = assert_usage_limited(&mut AntigravityDecoder::default(), &[&result]);
        assert_eq!(limit.window.as_deref(), Some("weekly"));

        // The limit text can arrive in an error step with the result saying nothing.
        let step = r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"error_message","message":"You have exhausted your capacity on this model."}}"#;
        let bare = r#"{"event":"result","result":{"status":"ERROR","response":""}}"#;
        assert_usage_limited(&mut AntigravityDecoder::default(), &[step, bare]);

        // A capacity blip or an unrelated failure is a plain error.
        for text in ["MODEL_CAPACITY_EXHAUSTED", "interrupted", "boom"] {
            let result = json!({"event": "result", "result": {"status": "ERROR", "error": text}})
                .to_string();
            let events = decode_all(&[&result]);
            assert!(
                matches!(
                    finished(&events)[0],
                    AgentEvent::Finished {
                        outcome: Outcome::Error { .. },
                        ..
                    }
                ),
                "{text}"
            );
        }
    }

    /// agy 1.6.1 compacts by itself, but one item too large to fit still fails the call with the
    /// Gemini API's wording, which agy's binary holds literally; it arrives as the result's error or
    /// in an error step. No overflowing run has been recorded.
    #[test]
    fn a_full_context_is_an_overflow() {
        let text = "The input token count (1196265) exceeds the maximum number of tokens allowed (1048575).";
        let result =
            json!({"event": "result", "result": {"status": "ERROR", "error": text}}).to_string();
        let message = assert_context_overflow(&mut AntigravityDecoder::default(), &[&result]);
        assert_eq!(message, text);

        let step = json!({"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"error_message","message":text}}).to_string();
        for result in [
            r#"{"event":"result","result":{"status":"ERROR","response":""}}"#,
            r#"{"event":"result","result":{"status":"ERROR","error":"error","finished_reason":"error"}}"#,
        ] {
            assert_context_overflow(&mut AntigravityDecoder::default(), &[&step, result]);
        }
    }

    #[test]
    fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
        for text in [
            "You have exhausted your quota on this model.",
            "RESOURCE_EXHAUSTED",
            "dial tcp: lookup generativelanguage.googleapis.com: no such host",
            "response exceeded the output token limit",
        ] {
            let result = json!({"event": "result", "result": {"status": "ERROR", "error": text}})
                .to_string();
            assert_not_context_overflow(&mut AntigravityDecoder::default(), &[&result]);
        }
    }

    #[test]
    fn reset_times_are_read_from_the_message() {
        assert_eq!(
            reset_after_seconds("quota will reset after 3h45m12s."),
            Some(13_512)
        );
        assert_eq!(
            reset_after_seconds("Resets in 2d 5h"),
            Some(2 * 86_400 + 5 * 3_600)
        );
        assert_eq!(reset_after_seconds("quota resets after 90s"), Some(90));
        assert_eq!(reset_after_seconds("resets at 3pm"), None);
        assert_eq!(reset_after_seconds("no mention"), None);
    }

    #[test]
    fn what_the_model_does_not_know_is_kept() {
        let events = decode_all(&[
            r#"{"event":"progress","progress":{"n":1}}"#,
            r#"{"event":"step_update","step_update":{"step_index":9,"state":"ACTIVE","step_type":"handoff","name":"x"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":"nine","state":"ACTIVE","step_type":"tool"}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","usage":"none"}}"#,
            "Waiting for authentication (timeout 60s)...",
            "",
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
                "unknown/step",
                "malformed/tool",
                "malformed/result",
                "noise"
            ]
        );
    }

    #[test]
    fn an_unknown_state_on_a_tool_step_with_an_error_is_still_a_result() {
        let events = decode_all(&[
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"CANCELLED","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{}}}}"#,
        ]);
        assert!(matches!(
            &events[1],
            AgentEvent::ToolResult {
                is_error: false,
                ..
            }
        ));
    }
}
