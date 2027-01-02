//! The CLI-neutral driver contract.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_api::domain::{
    AgentCommand, ChatAccess, DriverCapabilities, McpResolution, Question, QuestionAnswers,
    TURN_STAGING_PREFIX, TokenUsage, with_preamble,
};
use serde_json::Value;
use uuid::Uuid;

pub use crate::child_env::HostEnv;

/// Which conversation a run belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    /// Start a conversation, with this id if the CLI takes one up front (Claude does). It is a
    /// hint: a CLI that assigns its own ([`SessionIds::Assigned`]) ignores it. Either way the id
    /// to resume by is the one reported in [`AgentEvent::SessionStarted`].
    New(Uuid),
    /// Continue a conversation the CLI already knows, by the id it reported.
    Resume(String),
    /// Start a new conversation `new` that begins as a copy of the conversation `from`, which stays
    /// as it was. Only a driver whose [`DriverCapabilities::fork`] is true accepts it.
    Fork { from: String, new: Uuid },
}

/// How much the agent may do without asking. Each driver maps these onto its CLI's own modes and
/// refuses one it cannot honour rather than silently widening it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// The CLI's default: ask, so in a non-interactive run, refuse.
    #[default]
    Default,
    /// File edits allowed; other actions as default.
    AcceptEdits,
    /// The agent's own review approves routine actions and refuses risky ones. Only a driver
    /// that lists `auto` in its access modes is ever handed it; any other maps it to
    /// `AcceptEdits` and never to `Bypass`.
    Auto,
    /// Everything allowed. Plan runs use it only inside an isolated worktree; chat may use it on
    /// any checkout, primary included, because a person is watching (ADR-24).
    Bypass,
}

impl From<ChatAccess> for PermissionMode {
    fn from(access: ChatAccess) -> Self {
        match access {
            ChatAccess::Supervised => Self::Default,
            ChatAccess::AutoAcceptEdits => Self::AcceptEdits,
            ChatAccess::Auto => Self::Auto,
            ChatAccess::FullAccess => Self::Bypass,
        }
    }
}

/// One run of an agent CLI, in terms every CLI shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    pub prompt: String,
    pub session: Session,
    /// The CLI's own model name or alias; `None` for its default.
    pub model: Option<String>,
    pub permission: PermissionMode,
    /// Reasoning effort in the CLI's own vocabulary (`low` … `max` for Claude).
    pub effort: Option<String>,
    /// Text appended to the CLI's system prompt.
    pub append_system_prompt: Option<String>,
    pub cwd: Option<PathBuf>,
    /// Extra directories the agent may read and write besides `cwd` (Claude's `--add-dir`).
    pub add_dirs: Vec<PathBuf>,
    /// Stream partial text as it is generated (more events, livelier UI).
    pub partial: bool,
    /// Let the CLI ask the host before it runs a tool the mode does not allow, over its stdin
    /// (Claude's control protocol), instead of refusing it. The prompt then goes in on stdin too,
    /// not in the argv. A driver that cannot ask ignores it.
    pub permission_prompts: bool,
    /// The run may be handed messages while it runs ([`Decoder::steer`]). A driver whose CLI
    /// takes them only in another mode starts it that way (Pi's RPC mode); the others ignore it.
    pub steerable: bool,
    /// The MCP servers the run gets (OT plan c95247a4), driver-neutral: each driver renders the
    /// set its own way, with secrets as references to env vars the caller sets on the
    /// [`CommandSpec`]. `Some` means exactly this set: the CLI's own configured servers (the user's
    /// and the repository's) are left out. `None` leaves the CLI's MCP configuration alone.
    pub mcp: Option<McpResolution>,
    /// Shell commands the run may use without asking, as patterns in the CLI's own wildcard form
    /// (`pnpm run social:x-post *`). Only a driver whose
    /// [`DriverCapabilities::allowed_commands`] is true renders them; each is its own argument
    /// value, never joined into a shell string, and an empty list changes nothing. The caller
    /// has checked them (`ot_automation::check_allowed_commands`).
    pub allowed_commands: Vec<String>,
    /// Skills the CLI must not load, by name (OT plan 01a23a7f). Only a driver whose
    /// [`DriverCapabilities::hide_skills`](ot_api::domain::DriverCapabilities::hide_skills) is
    /// true renders them; an empty list changes nothing.
    pub hidden_skills: Vec<String>,
    /// Run with no tools, built in or MCP, for a run that only writes text: the servers of
    /// [`Self::mcp`] and [`Self::allowed_commands`] are then left out. Only a driver whose
    /// [`DriverCapabilities::no_tools`] is true honours it; the others ignore it and run with
    /// the tools [`Self::permission`] gives.
    pub no_tools: bool,
    /// Images sent with the turn (plan b8f7f54e), as absolute paths of the stored files. Only a
    /// driver whose [`DriverCapabilities::images`] is true is handed any; it hands them to the
    /// agent its own way: a flag, an ACP image block, or the path for the agent to open
    /// ([`Self::with_image_paths`]). Empty changes nothing.
    pub images: Vec<PathBuf>,
    /// Ask the CLI for its `/` commands ([`AgentEvent::Commands`]) when it only says them if
    /// asked (Claude, on a run that prompts). The others report them unasked.
    pub list_commands: bool,
}

impl RunRequest {
    /// This request as a CLI with `traits` takes it: a system prompt it has no flag for becomes a
    /// prefix of the prompt, and `cwd` leads the extra directories when the CLI needs it there
    /// too. Unchanged for a driver with the default traits (Claude's).
    #[must_use]
    pub fn adapted(&self, traits: &DriverTraits) -> Self {
        let mut request = self.clone();
        if traits.system_prompt == SystemPrompt::PromptPrefix
            && let Some(system) = request.append_system_prompt.take()
        {
            request.prompt = prefixed_prompt(&system, &self.prompt);
        }
        if traits.cwd_as_add_dir
            && let Some(cwd) = &request.cwd
            && !request.add_dirs.contains(cwd)
        {
            request.add_dirs.insert(0, cwd.clone());
        }
        request
    }

    /// This request for a CLI with no flag for a picture: the prompt names each image's path, for
    /// the agent to open with its own file tool. Unchanged without images.
    #[must_use]
    pub fn with_image_paths(mut self) -> Self {
        if !self.images.is_empty() {
            let mut preamble = "The user attached these images (absolute paths). Open each one \
                                with your file or image viewing tool before answering:"
                .to_owned();
            for image in &self.images {
                preamble.push_str("\n- ");
                preamble.push_str(&image.to_string_lossy());
            }
            self.prompt = with_preamble(&preamble, &self.prompt);
        }
        self
    }

    /// This request with each image's folder among the extra directories, for a CLI that reads
    /// only what it was given. Use it on staged images ([`StagedImages`]), whose folder holds
    /// this turn's images and no other upload.
    #[must_use]
    pub fn with_image_dirs(mut self) -> Self {
        for dir in self.images.iter().filter_map(|image| image.parent()) {
            if !self.add_dirs.iter().any(|added| added == dir) {
                self.add_dirs.push(dir.to_path_buf());
            }
        }
        self
    }

    /// A new-session run of `prompt` with every option at its default.
    pub fn new(prompt: impl Into<String>, session: Uuid) -> Self {
        Self {
            prompt: prompt.into(),
            session: Session::New(session),
            model: None,
            permission: PermissionMode::Default,
            effort: None,
            append_system_prompt: None,
            cwd: None,
            add_dirs: Vec::new(),
            partial: true,
            permission_prompts: false,
            steerable: false,
            mcp: None,
            allowed_commands: Vec::new(),
            hidden_skills: Vec::new(),
            no_tools: false,
            images: Vec::new(),
            list_commands: false,
        }
    }
}

/// `prompt` with `system` before it, for a CLI with no system-prompt flag.
#[must_use]
pub fn prefixed_prompt(system: &str, prompt: &str) -> String {
    with_preamble(system.trim_end(), prompt)
}

/// The executable a driver runs, found lazily: a missing CLI makes its driver unavailable, never
/// the daemon fail to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binary {
    /// The name looked up on `PATH` (`claude`).
    pub name: &'static str,
    /// Other names the same CLI installs under, tried after [`Self::name`] (Cursor's `agent`).
    /// An alias is accepted only when it resolves, through symlinks, to a file called `name`: a
    /// generic name such as `agent` may be some other program.
    pub aliases: &'static [&'static str],
    /// A variable naming the executable to run instead (`OT_CLAUDE_BIN`): a path, or a name to look
    /// up on `PATH`. Tests point it at a fake.
    pub override_env: &'static str,
    /// The arguments that make it print its version (`--version`).
    pub version_args: &'static [&'static str],
    /// How to install it, for a user whose CLI is missing.
    pub install: Install,
}

/// Where and how to install an agent CLI; a driver declares it next to its [`Binary`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Install {
    /// The vendor's official install or docs page.
    pub url: &'static str,
    /// Install commands, each a complete alternative (curl script, brew, npm).
    pub commands: &'static [&'static str],
}

impl Install {
    /// No known way: used by test fakes.
    pub const NONE: Self = Self {
        url: "",
        commands: &[],
    };
}

impl Binary {
    /// The program to start: the override when it is set and not empty, else the name.
    #[must_use]
    pub fn program(&self) -> OsString {
        std::env::var_os(self.override_env)
            .filter(|program| !program.is_empty())
            .unwrap_or_else(|| self.name.into())
    }

    /// Where [`Self::program`] is: itself when it is a path, else the first executable of that
    /// name on `PATH`, else in one of [`ot_api::WELL_KNOWN_DIRS`] (a CLI's own installer puts it
    /// in `~/.local/bin` whether or not the daemon's PATH names it). With no override, each of
    /// [`Self::aliases`] is then tried the same way, so an earlier name wins. `None` when it is
    /// not installed.
    #[must_use]
    pub fn resolve(&self) -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        self.resolve_in(crate::search_path::current().as_deref(), home.as_deref())
    }

    /// [`Self::resolve`] against `path` and `home` instead of the process environment.
    fn resolve_in(&self, path: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Option<PathBuf> {
        let program = PathBuf::from(self.program());
        if program.components().count() > 1 {
            return is_executable(&program).then_some(program);
        }
        let dirs: Vec<PathBuf> = path
            .into_iter()
            .flat_map(std::env::split_paths)
            .chain(ot_api::well_known_dirs(home))
            .collect();
        let find = |name: &Path| {
            dirs.iter()
                .map(|dir| dir.join(name))
                .find(|candidate| is_executable(candidate))
        };
        if let Some(found) = find(&program) {
            return Some(found);
        }
        if program.as_os_str() != self.name {
            return None;
        }
        self.aliases.iter().find_map(|alias| {
            dirs.iter()
                .map(|dir| dir.join(alias))
                .find(|candidate| is_executable(candidate) && self.is_alias_of_name(candidate))
        })
    }

    /// Whether `candidate` is, through its symlinks, the file [`Self::name`]: the installer links
    /// `agent` and `cursor-agent` to one `cursor-agent` file.
    fn is_alias_of_name(&self, candidate: &Path) -> bool {
        candidate
            .canonicalize()
            .is_ok_and(|real| real.file_name().is_some_and(|file| file == self.name))
    }
}

/// A file someone may execute.
fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Who picks a new conversation's id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionIds {
    /// The caller: the CLI takes [`Session::New`]'s id up front (Claude's `--session-id`).
    #[default]
    Requested,
    /// The CLI assigns its own and reports it in its first event (Codex, agy); the requested id
    /// is ignored.
    Assigned,
}

/// How a CLI takes [`RunRequest::append_system_prompt`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SystemPrompt {
    /// A flag of its own (Claude's `--append-system-prompt`).
    #[default]
    Flag,
    /// No flag: it goes before the prompt ([`prefixed_prompt`]; agy).
    PromptPrefix,
}

/// How a CLI is driven, where CLIs differ in ways the [`RunRequest`] does not express. The default
/// is Claude's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverTraits {
    pub session_ids: SessionIds,
    pub system_prompt: SystemPrompt,
    /// `cwd` must also be passed as an extra directory, or the agent cannot write there (agy).
    pub cwd_as_add_dir: bool,
    /// Close stdin at once, so a CLI that waits on it (agy, for an OAuth code) fails instead of
    /// hanging. Every driver so far wants it; with `false` stdin is a pipe nobody writes to.
    pub close_stdin: bool,
    /// The CLI is spoken to both ways for the whole run, as an ACP agent is ([`crate::acp`]):
    /// stdin is always a pipe, [`AgentDriver::stdin_prelude`] is written first whether or not the
    /// run prompts, and what the decoder hands back ([`Decoder::replies`]) is written as it comes.
    /// Such a driver is run with [`crate::process::run_request`], which knows the request.
    pub duplex: bool,
}

impl Default for DriverTraits {
    fn default() -> Self {
        Self {
            session_ids: SessionIds::default(),
            system_prompt: SystemPrompt::default(),
            cwd_as_add_dir: false,
            close_stdin: true,
            duplex: false,
        }
    }
}

/// A process to start: program and arguments as separate strings, so nothing is ever parsed by a
/// shell and no prompt can inject a flag or a command.
///
/// Its `Debug` prints the env's names only: the env may carry MCP secrets (OT plan c95247a4).
#[derive(Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    /// Variables set on the process on top of its allowlisted environment (the run id a hook
    /// needs, an MCP server's secret), admitted as given. The only way a secret reaches an agent.
    pub env: Vec<(OsString, OsString)>,
}

impl std::fmt::Debug for CommandSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: Vec<_> = self.env.iter().map(|(name, _)| name).collect();
        f.debug_struct("CommandSpec")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env", &env)
            .finish()
    }
}

/// A subscription usage limit that stopped the run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLimit {
    /// The CLI's window name (`five_hour`, `seven_day`, …); kept as text, windows get added.
    pub window: Option<String>,
    /// When it lifts, Unix seconds.
    pub resets_at: Option<i64>,
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Success,
    /// The CLI reported an error; `message` is its text, for people, never for matching.
    Error {
        message: String,
    },
    UsageLimited(UsageLimit),
    /// The conversation no longer fits the model's context window. The CLI refuses every later
    /// turn of the session the same way until it is cleared or compacted, so the host can start a
    /// fresh session. `message` is the CLI's text, for people.
    ContextOverflow {
        message: String,
    },
}

/// Whether `text` is a provider's or CLI's own "the conversation does not fit the context window"
/// error. Narrow on purpose: a usage limit, an output-token limit and a network error are worded
/// differently and never match. Every phrase is one a CLI or provider prints for exactly this, read
/// from the CLI's installed source or bundled binary (no overflowing run has been recorded yet):
///
/// - Claude Code (2.1.353): `Prompt is too long`; the API's "input length and max_tokens exceed
///   context limit";
/// - Codex (0.177.3): `Codex ran out of room in the model's context window`, `context_window_exceeded`;
/// - OpenAI and OpenCode (2.4.1): `context_length_exceeded`, `ContextOverflowError`, `exceeds the
///   context window`, `maximum context length`;
/// - Copilot (1.0.129, `runtime.node`), once its own compact-and-retry gave up: "The request still
///   exceeds the model's context limit after automatic recovery", "Automatic compaction has not
///   reduced the request below the model's context limit", "The provider rejected the prompt as too
///   long…", "Request exceeds the model's prompt budget after reserving output"; and the provider
///   texts it classifies: "input length exceeds context limit", "exceeded max context length",
///   "context size has been exceeded";
/// - Grok (1.0.116): xAI's "This model's maximum prompt length is …", its `exceed_context_size_error`
///   code, and Grok's own "This conversation is too large for the model's context window";
/// - Pi (1.10.0): its own "Context overflow recovery failed…", and provider texts from pi-ai's
///   `OVERFLOW_PATTERNS`: Bedrock's "Input is too long for requested model", LiteLLM's "context
///   window exceeded", MiniMax's "context window exceeds limit", Kimi's "exceeded model token
///   limit", Groq's "reduce the length of the messages", the generic "context length exceeded";
/// - Gemini (Antigravity 1.6.1 holds it literally, and pi-ai lists it): "The input token count (N)
///   exceeds the maximum number of tokens allowed (M)";
/// - Cline (3.0.77): "The conversation (still) exceeds the model's context window…";
/// - Hermes (1.0.6, `agent/turn_failure_copy.py`): "This conversation has grown too long for
///   {model} to read…", "This conversation is too long for {model} and automatic shrinking is
///   turned off…";
/// - Goose (1.64.0): "The conversation is too long for the model's context window.", "Context
///   length exceeded: …", "Failed to compact: context limit exceeded even after removing all tool
///   responses", "… exceeds the model's effective context window …";
/// - local servers behind OpenCode: llama.cpp's "request (N tokens) exceeds the available context
///   size" (`exceed_context_size_error`), Ollama 0.40's "the input length exceeds the context
///   length" and "input exceeds maximum context length…", LM Studio's "… greater than the context
///   length" (as OpenCode's and pi-ai's lists have it; LM Studio was not installed to check).
///
/// Left out because they also name something else: Grok's bare "prompt too long" (its composer's
/// own size limit), "too many tokens" (Bedrock's throttle), a bare 413 or "request too large".
#[must_use]
pub fn is_context_overflow(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "prompt is too long",
        "exceed context limit",
        "exceeds context limit",
        "ran out of room in the model's context window",
        "context_window_exceeded",
        "context_length_exceeded",
        "contextoverflowerror",
        "exceeds the context window",
        "exceeds context window",
        "maximum context length",
        // Copilot.
        "still exceeds the model's context limit",
        "below the model's context limit",
        "rejected the prompt as too long",
        "prompt budget after reserving output",
        "exceeded max context length",
        "context size has been exceeded",
        // Grok and xAI.
        "maximum prompt length",
        "exceed_context_size_error",
        "conversation is too large for the model's context window",
        // Pi and the providers it lists.
        "context overflow recovery failed",
        "input is too long for requested model",
        "context window exceeded",
        "context window exceeds limit",
        "exceeded model token limit",
        "reduce the length of the messages",
        "context length exceeded",
        // Gemini.
        "exceeds the maximum number of tokens allowed",
        // Cline.
        "exceeds the model's context window",
        // Hermes.
        "has grown too long for",
        "conversation is too long for",
        // Goose.
        "too long for the model's context window",
        "context limit exceeded even after",
        "exceeds the model's effective context window",
        // llama.cpp, Ollama and LM Studio.
        "exceeds the available context size",
        "exceeds the context length",
        "greater than the context length",
        // Ollama 0.40.22 at run time (seen through OpenCode, 2026-12-23).
        "prompt is longer than the context length",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

/// How a run that failed with `message` ended: [`Outcome::ContextOverflow`] when the text is a
/// full context window ([`is_context_overflow`]), otherwise [`Outcome::Error`]. A caller checks
/// for a usage limit first.
#[must_use]
pub(crate) fn error_outcome(message: String) -> Outcome {
    if is_context_overflow(&message) {
        Outcome::ContextOverflow { message }
    } else {
        Outcome::Error { message }
    }
}

/// What happened in a run, in terms every CLI shares. The loop and the UI see only these.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// The CLI's own `/` commands, built in and custom, as it reports them: the whole list, those
    /// that only work in its terminal UI left out. A description may be empty.
    Commands(Vec<AgentCommand>),
    /// What became of a message handed to the run ([`Decoder::steer`]), by its [`Steer::id`]:
    /// `taken` once the agent has it, false when the CLI refused it. A message the run ends
    /// without reporting was not taken.
    Steered {
        id: String,
        taken: bool,
    },
    SessionStarted {
        session_id: String,
        model: Option<String>,
    },
    /// A piece of assistant text as it streams. The full text follows as [`AgentEvent::Text`].
    TextDelta(String),
    /// A complete assistant text block.
    Text(String),
    Thinking(String),
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    /// The latest lines of a call that is still running. Each one replaces the one before, whether
    /// the CLI sends the whole output so far or only what is new: the driver keeps the tail
    /// ([`ot_api::domain::OutputTail`]). Live only, never stored; the call's
    /// [`AgentEvent::ToolResult`] replaces it.
    ToolOutput {
        id: String,
        output: String,
    },
    /// The CLI compacted the conversation natively (Claude Code's `/compact`): the session goes on
    /// under the same id from `summary`. Token counts are the context before and after.
    Compacted {
        summary: Option<String>,
        pre_tokens: Option<u64>,
        post_tokens: Option<u64>,
    },
    /// The CLI refused a tool call for lack of permission.
    PermissionDenied {
        tool: String,
        message: String,
    },
    /// The CLI asks the host whether it may run a tool, and waits for the answer
    /// ([`AgentDriver::permission_response`]). Only a run with [`RunRequest::permission_prompts`]
    /// yields it; a request the CLI never answers ends with the run, as a stdin that closed.
    PermissionRequested {
        /// The id the answer must carry.
        request_id: String,
        tool: String,
        /// The tool's input as the CLI would run it; an allow hands it back unchanged.
        input: Value,
        /// The tool call this request is for, once the CLI reports it.
        tool_use_id: Option<String>,
        /// The CLI's one-line reason to ask, for people.
        description: Option<String>,
        /// The path outside the allowed directories that made it ask, when one did.
        blocked_path: Option<String>,
    },
    /// The agent asks the user clarifying `questions` and waits for the answers
    /// ([`AgentDriver::question_response`]). Like [`AgentEvent::PermissionRequested`] it needs a
    /// run with [`RunRequest::permission_prompts`], and unlike it no access mode answers it: full
    /// access approves tools, never a question.
    QuestionAsked {
        /// The id the answer must carry.
        request_id: String,
        questions: Vec<Question>,
        /// The question tool's input as the CLI sent it; the answer hands it back.
        input: Value,
        /// The tool call this question is, once the CLI reports it.
        tool_use_id: Option<String>,
    },
    Finished {
        outcome: Outcome,
        /// The final answer text, as a plain non-streaming run would print it.
        result: Option<String>,
        cost_usd: Option<f64>,
        turns: Option<u32>,
        /// Tokens summed over every model call in the run.
        usage: Option<TokenUsage>,
        /// The usage of the run's last model call; its prompt size is the context used.
        last_call_usage: Option<TokenUsage>,
        /// The context window of the run's model, when the CLI reports it.
        context_window: Option<u64>,
    },
    /// The agent started a subagent of its own (OT plan 95d8cd91): a helper the CLI runs inside this
    /// run, not a task OT delegated. `id` names it in terms the driver chooses, stable for the run
    /// and the same on every [`AgentEvent::Subagent`] and the [`AgentEvent::SubagentEnded`] that
    /// belong to it.
    SubagentStarted {
        id: String,
        /// The subagent that started this one, when it is nested; `None` for the run's own agent.
        parent: Option<String>,
        /// The run's own tool call that started it, as the timeline shows that call.
        call_id: Option<String>,
        /// A name for people: the CLI's description of the task.
        title: String,
        /// What it was asked to do, when the CLI says.
        prompt: Option<String>,
    },
    /// One step of a subagent: its text, thinking, tool call or tool result, never anything else.
    /// It is not the run's own, so it leaves the run's timeline and goes to the subagent's.
    Subagent {
        id: String,
        event: Box<AgentEvent>,
    },
    /// A subagent is done.
    SubagentEnded {
        id: String,
        outcome: SubagentOutcome,
    },
    /// An event the driver parsed but has no shared meaning for (status pings, token estimates),
    /// or one the model does not know. Kept so nothing is silently dropped; logged, not shown.
    Other {
        kind: String,
        raw: Value,
    },
}

/// How a subagent ended (OT plan 95d8cd91).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentOutcome {
    Completed,
    Failed {
        message: Option<String>,
    },
    /// The CLI stopped it, or the user did.
    Stopped,
}

/// The host's answer to an [`AgentEvent::PermissionRequested`]. There is no "allow always": the
/// CLI's own suggestions are not offered.
#[derive(Clone, Debug, PartialEq)]
pub enum PermissionDecision {
    /// Run the tool with `input`, normally the request's own, unchanged.
    Allow { input: Value },
    /// Refuse it; the model sees `message` as the tool's error (the driver's default when `None`).
    Deny { message: Option<String> },
}

/// One agent CLI.
pub trait AgentDriver: Send + Sync {
    /// A stable id, e.g. `claude`.
    fn id(&self) -> &'static str;

    /// What this driver supports: models, efforts, access modes and targets (ADR-24).
    fn capabilities(&self) -> DriverCapabilities;

    /// The installed CLI it runs; `None` for a driver that needs none (a test fake), which is
    /// always available.
    fn binary(&self) -> Option<Binary> {
        None
    }

    /// Where the account a run bills can be read from, for `agents.list`; unsupported by default.
    fn account_source(&self) -> crate::AccountSource {
        crate::AccountSource::Unsupported
    }

    /// How the CLI is asked how much of a subscription is left, for `usage.limits.*`; unsupported by
    /// default, which the user is told as "does not report limits".
    fn limits_source(&self) -> crate::LimitsSource {
        crate::LimitsSource::Unsupported
    }

    /// Why a run cannot start now although the CLI is installed, for people; `None` (the
    /// default) when nothing is known to be in the way. Read fresh for every status: it is never
    /// cached with the rest of one.
    fn unavailable(&self) -> Option<String> {
        None
    }

    /// Why the installed CLI, whose `--version` printed `version` (its first line), cannot run
    /// this driver, for people; `None` (the default) for any version, and for one that cannot be
    /// read. Joined to [`Self::unavailable`] by [`crate::account::unavailable`].
    fn unsupported_version(&self, _version: &str) -> Option<String> {
        None
    }

    /// Why the installed CLI cannot run this driver when its version could not be read at all
    /// (`--version` failed or printed nothing), for people; `None` (the default) lets it run.
    fn unreadable_version(&self) -> Option<String> {
        None
    }

    /// Whether a run reads the CLI's version first, to refuse one that
    /// [`Self::unsupported_version`] or [`Self::unreadable_version`] rules out
    /// ([`crate::Drivers::version_refusal`]). `false` by default: nothing is spawned for it.
    fn version_gated(&self) -> bool {
        false
    }

    /// Whether only some versions of the CLI can fork a session, so [`Self::fork_unsupported`] is
    /// asked. `false` by default.
    fn fork_version_gated(&self) -> bool {
        false
    }

    /// Why the installed CLI, by the version line it printed, cannot fork a session, for people;
    /// `None` (the default) when it can. The chat then forks through the handoff history.
    fn fork_unsupported(&self, _version: &str) -> Option<String> {
        None
    }

    /// The arguments that make the CLI list the models its logins offer, for a driver that does
    /// not know them up front; empty (the default) for one that does. Its stdout goes to
    /// [`Self::models_listed`] whenever the driver's status is probed.
    fn models_command(&self) -> &'static [&'static str] {
        &[]
    }

    /// What [`Self::models_command`] printed: the driver's capabilities follow it. Output that
    /// is no list changes nothing.
    fn models_listed(&self, _stdout: &str) {}

    /// The id in [`Self::capabilities`]' models that stands for `native`, a model id as the CLI
    /// records it in its own sessions; `None` when this driver lists nothing for it. By default
    /// only a listed id stands for itself. Read it through [`crate::Drivers::listed_model`],
    /// which also knows the user's added models.
    fn listed_model(&self, native: &str) -> Option<String> {
        self.capabilities()
            .models
            .into_iter()
            .map(|model| model.id)
            .find(|id| id == native)
    }

    /// How the CLI is driven where CLIs differ; Claude's by default.
    fn traits(&self) -> DriverTraits {
        DriverTraits::default()
    }

    /// Whether the run of `request` is [`DriverTraits::duplex`]: a driver that runs only some
    /// requests over ACP (those that ask the app, plan 01a2804e) and the rest in its CLI's
    /// headless mode says which here. [`Self::traits`]' `duplex` by default. Read by
    /// [`crate::process::run_request`].
    fn duplex_for(&self, _request: &RunRequest) -> bool {
        self.traits().duplex
    }

    /// How this driver's CLI takes `entry`, one of an automation's allowed commands in OT's format
    /// (literal words, optionally followed by ` *`), in its own native allow-list. Used only when
    /// the driver cannot ask the app ([`DriverCapabilities::permission_prompts`] false); read it
    /// through [`crate::express_allowed_command`], which also refuses a widened form that is no
    /// longer a safe allowed command. Unsupported by default.
    fn native_allowed_command(&self, _entry: &str) -> crate::AllowedCommandForm {
        crate::AllowedCommandForm::Unsupported
    }

    /// What must be read before [`Self::command`] and may take seconds: a key kept in 1Password.
    /// Awaited before every run; an error, for people, ends it. Nothing by default.
    fn before_run(&self) -> crate::mcp::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// The process to start for `request`. Errors when the CLI cannot honour a request field.
    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String>;

    /// Give the run `spec` starts the flags or settings this driver's guard form needs
    /// ([`crate::driver_guard`], plan 01a28f12), with `hook_command` the shell command its hook
    /// or extension runs ([`ot_guard::HOOK_COMMAND`], quoted). Only called for a guarded loop
    /// run, after [`Self::command`]; a hook file in the worktree is the runner's to write.
    /// Nothing to do by default.
    fn apply_guard(&self, _spec: &mut CommandSpec, _hook_command: &str) -> Result<(), String> {
        Ok(())
    }

    /// Whether a run can be given folders outside its working directory to read
    /// ([`RunRequest::add_dirs`]). A turn that attached a file for one that cannot fails, saying so.
    fn takes_extra_dirs(&self) -> bool {
        true
    }

    /// Put [`RunRequest::images`] where the CLI may read them, before [`Self::command`], rewriting
    /// the paths to the staged files. The returned guard removes what was staged when it is
    /// dropped: keep it until the run ends. Nothing to do, and `None`, by default.
    fn stage_images(&self, _request: &mut RunRequest) -> Result<Option<StagedImages>, String> {
        Ok(None)
    }

    /// The run started from `spec` has ended (it exited, failed to start, or was stopped):
    /// remove what must not outlive it, a copy of a key say. Called by [`crate::process::run`];
    /// nothing to do by default.
    fn run_ended(&self, _spec: &CommandSpec) {}

    /// Remove what the driver keeps for the session `session_id` (a folder of its own, say),
    /// once the thread or run it belonged to is gone and no turn will resume it. A session it
    /// keeps nothing for, or that is already gone, is no error. Nothing to do by default.
    fn forget_session(&self, _session_id: &str) -> std::io::Result<()> {
        Ok(())
    }

    /// The host variables the CLI needs to log in, beyond the base keys every child gets. The
    /// process runs with an allowlisted environment ([`crate::child_env`]), never the daemon's own.
    fn host_env(&self) -> HostEnv {
        HostEnv::NONE
    }

    /// The lines to write to the CLI's stdin before anything else, without their newlines: the
    /// prompt of a run that takes it there ([`RunRequest::permission_prompts`]). Empty by default.
    fn stdin_prelude(&self, _request: &RunRequest) -> Vec<String> {
        Vec::new()
    }

    /// The stdin line (no newline) that answers the permission request `request_id`; `None` for a
    /// driver that cannot be asked ([`DriverCapabilities::permission_prompts`] false).
    fn permission_response(
        &self,
        _request_id: &str,
        _decision: &PermissionDecision,
    ) -> Option<String> {
        None
    }

    /// How long the vendor keeps a prompt cached after its last use, so a message sent later
    /// starts from a cold, full-price context (plan 01a2a1b8, C1). `None` is unknown: only a
    /// lifetime the vendor documents is filled in, and a driver without one is never compacted
    /// between automation runs to save the cache.
    ///
    /// Unknown for every other driver (checked 2026-12-24). Cursor, Copilot, OpenCode, Pi, Goose,
    /// Cline, Hermes and `local` run whichever model or endpoint the user picks, and no one figure
    /// holds for them all. Grok: xAI says entries can be evicted and gives no duration
    /// (<https://docs.grok.com/developers/advanced-api-usage/prompt-caching/best-practices>).
    /// Antigravity: it documents none, and Gemini's implicit caching guarantees no window
    /// (<https://ai.google.dev/gemini-api/docs/generate-content/caching>, which announces a
    /// 5-minute minimum for Gemini 4 from 2027-01-12: not in effect yet, and about the Gemini
    /// API, not `agy`).
    fn prompt_cache_lifetime(&self) -> Option<std::time::Duration> {
        None
    }

    /// Whether a run of this driver in `access` can be steered ([`Decoder::steer`]), when it was
    /// started by an automation (`unattended`) or by a person. Only a driver whose
    /// [`DriverCapabilities::steer`] is true says so for any.
    fn steers_run(&self, _access: PermissionMode, _unattended: bool) -> bool {
        false
    }

    /// The stdin line (no newline) that answers the question request `request_id`, whose tool
    /// input was `input`, with `answers`. A declined question is a
    /// [`Self::permission_response`] deny instead. `None` for a driver that cannot be asked.
    fn question_response(
        &self,
        _request_id: &str,
        _input: &Value,
        _answers: &QuestionAnswers,
    ) -> Option<String> {
        None
    }

    /// A decoder for one run's stdout. Per run because some meanings span lines (Claude reports a
    /// usage limit in one event and the failure it caused in a later one).
    fn decoder(&self) -> Box<dyn Decoder>;

    /// [`Self::decoder`] for the run `spec` starts. A driver overrides it when its CLI leaves
    /// something the events need out of its output, such as the session's id (Goose).
    fn decoder_for(&self, _spec: &CommandSpec) -> Box<dyn Decoder> {
        self.decoder()
    }

    /// [`Self::decoder_for`] for the run of `request` that `spec` starts, for a driver whose
    /// decoder needs the request itself: an ACP driver's ([`crate::acp`]) opens the session and
    /// sends the prompt as the agent answers. [`Self::decoder_for`] by default.
    fn run_decoder(&self, _request: &RunRequest, spec: &CommandSpec) -> Box<dyn Decoder> {
        self.decoder_for(spec)
    }

    /// The outcome when the process ended without a terminal event (killed, crashed).
    fn exit_without_result(&self, code: Option<i32>, stderr: &str) -> Outcome {
        Outcome::Error {
            message: format!(
                "exited with {} before finishing: {}",
                code.map_or_else(|| "a signal".to_owned(), |c| c.to_string()),
                stderr.trim()
            ),
        }
    }
}

/// A run's images staged into a folder of their own (plan b8f7f54e, as v1 did): a
/// [`TURN_STAGING_PREFIX`] folder beside the first image, owner-only, holding a hard link (or a
/// copy, where a link is impossible) of each. Granting the folder lets the agent read this
/// turn's images and no other upload, and a link keeps a file readable even if the cleanup pass
/// deletes the original mid-run. Dropping it removes the folder.
#[derive(Debug)]
pub struct StagedImages {
    dir: PathBuf,
}

impl StagedImages {
    /// [`Self::stage`] for `request`'s images, pointing it at the staged copies: what a driver
    /// that hands the agent their paths does in [`AgentDriver::stage_images`]. `None`, and
    /// nothing staged, for a request with no images.
    pub fn stage_request(request: &mut RunRequest) -> Result<Option<Self>, String> {
        if request.images.is_empty() {
            return Ok(None);
        }
        let (staged, paths) = Self::stage(&request.images)
            .map_err(|err| format!("could not stage the attached images: {err}"))?;
        request.images = paths;
        Ok(Some(staged))
    }

    /// Stage `images` (duplicates once each); returns the guard and the staged paths, in order.
    /// A failure removes what was staged.
    pub fn stage(images: &[PathBuf]) -> std::io::Result<(Self, Vec<PathBuf>)> {
        let parent = images
            .first()
            .and_then(|first| first.parent())
            .ok_or_else(|| std::io::Error::other("no image to stage"))?;
        let dir = parent.join(format!("{TURN_STAGING_PREFIX}{}", Uuid::now_v7().simple()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir)?;
        // The guard exists from here on, so an early return removes the folder.
        let staged = Self { dir };
        let mut paths: Vec<PathBuf> = Vec::with_capacity(images.len());
        for image in images {
            let name = image.file_name().ok_or_else(|| {
                std::io::Error::other(format!("{} has no file name", image.display()))
            })?;
            let target = staged.dir.join(name);
            if paths.contains(&target) {
                continue;
            }
            if std::fs::hard_link(image, &target).is_err() {
                std::fs::copy(image, &target)?;
            }
            paths.push(target);
        }
        Ok((staged, paths))
    }

    /// The folder the images are in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for StagedImages {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_dir_all(&self.dir)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%err, dir = %self.dir.display(), "could not remove a turn's staged images");
        }
    }
}

/// Remove the folder a driver keeps for the session `session_id` under `root` (one per thread,
/// named by the id OT gave out). An id that is no UUID names no such folder, and a folder that is
/// gone is no error. Links in it are removed, never followed.
pub(crate) fn remove_session_folder(root: Option<&Path>, session_id: &str) -> std::io::Result<()> {
    let (Some(root), Ok(id)) = (root, Uuid::parse_str(session_id)) else {
        return Ok(());
    };
    match std::fs::remove_dir_all(root.join(id.to_string())) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// How often [`Decoder::idle`] is called, in seconds.
pub(crate) const IDLE_EVERY: u64 = 2;

/// Turns one run's stdout, line by line, into events.
///
/// The contract every driver keeps, and proves in its tests:
/// - a run that ends with a terminal event yields exactly one [`AgentEvent::Finished`];
/// - a subscription usage limit ends the run as `Finished { outcome: Outcome::UsageLimited(..) }`,
///   never as an [`Outcome::Error`], so the loop can wait for the reset rather than fail the task
///   ([`crate::testing::assert_usage_limited`] checks it).
pub trait Decoder: Send {
    /// Events for one line. Non-JSON noise becomes [`AgentEvent::Other`].
    fn decode(&mut self, line: &str) -> Vec<AgentEvent>;

    /// The lines (no newlines) to write to the CLI's stdin now, in order, because of what was
    /// decoded so far: the next request of a protocol, or an answer the decoder gives on its own.
    /// Read after every [`Self::decode`], and only for a [`DriverTraits::duplex`] run; empty by
    /// default.
    fn replies(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// The stdin line (no newline) that hands `steer` to the running agent without stopping it;
    /// the decoder remembers it and reports it with [`AgentEvent::Steered`]. `None` when the run
    /// cannot take it now (not ready yet, or over), and always by default. A decoder that
    /// returned a line holds its [`AgentEvent::Finished`] back until the CLI is done with the
    /// message too, where the CLI answers it after the turn it was sent into.
    fn steer(&mut self, _steer: &Steer) -> Option<String> {
        None
    }

    /// Events due while the CLI says nothing: called every [`IDLE_EVERY`] seconds of a run that
    /// has not finished, whether or not it has printed. A decoder that reads records the CLI
    /// keeps beside its stream (native subagents) uses it; empty by default.
    fn idle(&mut self) -> Vec<AgentEvent> {
        Vec::new()
    }

    /// Events held back until the output ended: called once, after the last line.
    fn at_end(&mut self) -> Vec<AgentEvent> {
        Vec::new()
    }
}

/// A message for a running agent ([`Decoder::steer`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Steer {
    /// A UUID of the caller's, which [`AgentEvent::Steered`] names.
    pub id: String,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> RunRequest {
        RunRequest {
            append_system_prompt: Some("Be terse.\n".to_owned()),
            cwd: Some(PathBuf::from("/work")),
            add_dirs: vec![PathBuf::from("/extra")],
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    /// Each agent's own overflow text, as its installed CLI holds it.
    #[test]
    fn every_agent_s_overflow_text_is_one() {
        for text in [
            "Prompt is too long",
            "Codex ran out of room in the model\u{2019}s context window. Start a new thread.",
            "The request still exceeds the model's context limit after automatic recovery",
            "Automatic compaction has not reduced the request below the model's context limit",
            "Request exceeds the model's prompt budget after reserving output",
            "This model's maximum prompt length is 131072 but the request contains 537812 tokens",
            "This conversation is too large for the model's context window. Use /new to start a new session.",
            "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model.",
            "The input token count (1196265) exceeds the maximum number of tokens allowed (1048575).",
            "The conversation still exceeds the model's context window after compacting it. Start a new session or switch to a model with a larger context window.",
            "This conversation has grown too long for gpt-5 to read, and Hermes couldn't shrink it enough automatically.",
            "This conversation is too long for gpt-5 and automatic shrinking is turned off in your settings (compression.enabled).",
            "The conversation is too long for the model's context window. Please resend your message to try again.",
            "Context length exceeded: prompt too long",
            "request (40000 tokens) exceeds the available context size (32768 tokens), try increasing it",
            "the input length (9000 tokens) exceeds the context length (8192)",
            "input exceeds maximum context length and cannot be truncated further",
            // Ollama 0.40.22, from a real run with a 2048-token window.
            "the prompt is longer than the context length currently available to the model; shorten the prompt, adjust the context length in settings, or use a model with a longer context length",
        ] {
            assert!(is_context_overflow(text), "{text}");
        }
    }

    /// Usage limits, rate limits, output-token limits, network errors and the notices a CLI prints
    /// while it compacts by itself, from every agent: none is a full context.
    #[test]
    fn a_usage_limit_or_a_network_error_is_never_an_overflow() {
        for text in [
            // Claude Code and Codex.
            "Claude AI usage limit reached|1767225600",
            "You've hit your usage limit. Upgrade to Pro or try again in 2 hours.",
            "stream disconnected before completion: error sending request",
            // Copilot.
            "You've hit your weekly rate limit. Your limit resets in 3 days.",
            "Rate limit hit. Switch to the auto model?",
            "Connection to the API or proxy was refused (ECONNREFUSED). Retrying...",
            "Request failed due to a transient API error. Retrying...",
            "The conversation exceeded the model's context limit. Compacting history and retrying...",
            "Your previous response reached the output token limit",
            // Cursor.
            "You've hit your usage limit for fast requests",
            "Cannot use this model: not-a-real-model",
            // Grok.
            "You\u{2019}ve reached your free Grok Build usage limit for now. Get SuperGrok for much higher limits, or try again later",
            "rate_limit_exceeded",
            "Prompt too long (70000 chars / 70000 bytes; max ~64 KiB)",
            "this store's memory is too large for the model's context window",
            "grok stopped: max_tokens",
            // Pi.
            "Monthly usage limit reached",
            "insufficient_quota",
            "ThrottlingException: Too many tokens, please wait before trying again.",
            "Truncated response recovery failed after one compact-and-retry attempt.",
            "fetch failed",
            "503 Service Unavailable: overloaded",
            // Antigravity.
            "You have exhausted your quota on this model.",
            "RESOURCE_EXHAUSTED",
            "response exceeded the output token limit",
            // Goose.
            "Rate limited \u{2014} wait a moment and try again.",
            "Credits exhausted.",
            "Network error \u{2014} check your internet connection.",
            "Response reached the model's output-token limit and may be incomplete.",
            "gpt-4o-mini has a smaller context window (8192 tokens) than the current session",
            // Cline.
            "Rate limit exceeded",
            "Model reached the maximum output token limit before completing the turn",
            // Hermes.
            "gpt-5 didn't answer after 3 attempts \u{2014} it looks temporarily unavailable.",
            // OpenCode and local servers.
            "connect ECONNREFUSED 127.0.0.1:11434",
            "the model reached its output token limit",
            "Cannot connect to API: connect ECONNREFUSED 127.0.0.1:11500",
        ] {
            assert!(!is_context_overflow(text), "{text}");
        }
    }

    #[test]
    fn the_default_traits_leave_a_request_alone() {
        assert_eq!(request().adapted(&DriverTraits::default()), request());
    }

    #[test]
    fn a_system_prompt_without_a_flag_becomes_a_prefix() {
        let traits = DriverTraits {
            system_prompt: SystemPrompt::PromptPrefix,
            ..DriverTraits::default()
        };
        let adapted = request().adapted(&traits);
        assert_eq!(adapted.prompt, "Be terse.\n\nhi");
        assert_eq!(adapted.append_system_prompt, None);
        let none = RunRequest::new("hi", Uuid::nil()).adapted(&traits);
        assert_eq!(none.prompt, "hi");
    }

    #[test]
    fn cwd_leads_the_extra_directories_once() {
        let traits = DriverTraits {
            cwd_as_add_dir: true,
            ..DriverTraits::default()
        };
        let adapted = request().adapted(&traits);
        assert_eq!(
            adapted.add_dirs,
            [PathBuf::from("/work"), PathBuf::from("/extra")]
        );
        assert_eq!(adapted.adapted(&traits).add_dirs.len(), 2);
    }

    #[test]
    fn an_empty_override_falls_back_to_the_name() {
        let binary = Binary {
            name: "ot-agent-cli",
            aliases: &[],
            override_env: "OT_SURELY_UNSET_AGENT_BIN",
            install: Install::NONE,
            version_args: &["--version"],
        };
        assert_eq!(binary.program(), "ot-agent-cli");
        assert_eq!(binary.resolve(), None);
    }

    /// An executable script at `dir/name`.
    fn fake_cli(dir: &Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(dir).expect("mkdir");
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    #[test]
    fn a_cli_off_path_is_found_in_the_well_known_dirs() {
        let home = tempfile::tempdir().expect("tempdir");
        let local = fake_cli(&home.path().join(".local/bin"), "ot-agent-local");
        let opencode = fake_cli(&home.path().join(".opencode/bin"), "ot-agent-opencode");
        let bare = std::ffi::OsStr::new(ot_api::STATIC_PATH);
        let binary = |name| Binary {
            name,
            aliases: &[],
            override_env: "OT_SURELY_UNSET_AGENT_BIN",
            install: Install::NONE,
            version_args: &["--version"],
        };
        assert_eq!(
            binary("ot-agent-local").resolve_in(Some(bare), Some(home.path())),
            Some(local)
        );
        assert_eq!(
            binary("ot-agent-opencode").resolve_in(None, Some(home.path())),
            Some(opencode)
        );
        assert_eq!(
            binary("ot-agent-local").resolve_in(Some(bare), None),
            None,
            "no home, no home-relative dirs"
        );
    }

    #[test]
    fn the_path_wins_over_the_well_known_dirs() {
        let home = tempfile::tempdir().expect("tempdir");
        fake_cli(&home.path().join(".local/bin"), "ot-agent-both");
        let on_path = fake_cli(&home.path().join("on-path"), "ot-agent-both");
        let binary = Binary {
            name: "ot-agent-both",
            aliases: &[],
            override_env: "OT_SURELY_UNSET_AGENT_BIN",
            install: Install::NONE,
            version_args: &["--version"],
        };
        let path = home.path().join("on-path");
        assert_eq!(
            binary.resolve_in(Some(path.as_os_str()), Some(home.path())),
            Some(on_path)
        );
    }

    fn cursor_like(aliases: &'static [&'static str]) -> Binary {
        Binary {
            name: "ot-cursor-agent",
            aliases,
            override_env: "OT_SURELY_UNSET_AGENT_BIN",
            install: Install::NONE,
            version_args: &["--version"],
        }
    }

    /// What Cursor's installer lays down: `agent` and `cursor-agent` both link to one file.
    fn cursor_install(home: &Path, links: &[&str]) -> PathBuf {
        let real = fake_cli(
            &home.join(".local/share/cursor-agent/versions/1"),
            "ot-cursor-agent",
        );
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).expect("mkdir");
        for link in links {
            std::os::unix::fs::symlink(&real, bin.join(link)).expect("symlink");
        }
        bin
    }

    #[test]
    fn an_alias_is_found_when_the_primary_name_is_missing() {
        let home = tempfile::tempdir().expect("tempdir");
        let bin = cursor_install(home.path(), &["ot-agent-alias"]);
        assert_eq!(
            cursor_like(&["ot-agent-alias"]).resolve_in(None, Some(home.path())),
            Some(bin.join("ot-agent-alias"))
        );
    }

    #[test]
    fn the_primary_name_wins_over_an_alias() {
        let home = tempfile::tempdir().expect("tempdir");
        let bin = cursor_install(home.path(), &["ot-agent-alias", "ot-cursor-agent-link"]);
        std::fs::rename(bin.join("ot-agent-alias"), bin.join("zz")).expect("rename");
        let binary = Binary {
            name: "ot-cursor-agent-link",
            ..cursor_like(&["zz"])
        };
        assert_eq!(
            binary.resolve_in(None, Some(home.path())),
            Some(bin.join("ot-cursor-agent-link"))
        );
    }

    #[test]
    fn an_alias_that_is_another_program_is_not_accepted() {
        let home = tempfile::tempdir().expect("tempdir");
        fake_cli(&home.path().join(".local/bin"), "ot-agent-alias");
        assert_eq!(
            cursor_like(&["ot-agent-alias"]).resolve_in(None, Some(home.path())),
            None,
            "a generic `agent` that is not a link to the primary file is someone else's"
        );
    }

    #[test]
    fn an_earlier_alias_wins_and_the_path_comes_before_well_known_dirs() {
        let home = tempfile::tempdir().expect("tempdir");
        let bin = cursor_install(home.path(), &["ot-alias-a", "ot-alias-b"]);
        assert_eq!(
            cursor_like(&["ot-alias-b", "ot-alias-a"]).resolve_in(None, Some(home.path())),
            Some(bin.join("ot-alias-b"))
        );
        let other = home.path().join("elsewhere");
        std::fs::create_dir_all(&other).expect("mkdir");
        let real = home
            .path()
            .join(".local/share/cursor-agent/versions/1/ot-cursor-agent");
        std::os::unix::fs::symlink(&real, other.join("ot-alias-b")).expect("symlink");
        assert_eq!(
            cursor_like(&["ot-alias-b"]).resolve_in(Some(other.as_os_str()), Some(home.path())),
            Some(other.join("ot-alias-b"))
        );
    }
}
