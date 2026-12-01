//! The CLI-neutral driver contract.

use std::ffi::OsString;
use std::path::PathBuf;

use ot_api::domain::{ChatAccess, DriverCapabilities, TokenUsage};
use serde_json::Value;
use uuid::Uuid;

pub use crate::child_env::HostEnv;

/// Which conversation a run belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    /// Start a conversation with this id. Claude takes the id up front; a CLI that assigns its own
    /// reports it in [`AgentEvent::SessionStarted`].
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
    /// Everything allowed. Plan runs use it only inside an isolated worktree; chat may use it on
    /// any checkout, primary included, because a person is watching (ADR-24).
    Bypass,
}

impl From<ChatAccess> for PermissionMode {
    fn from(access: ChatAccess) -> Self {
        match access {
            ChatAccess::Supervised => Self::Default,
            ChatAccess::AutoAcceptEdits => Self::AcceptEdits,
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
}

impl RunRequest {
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
        }
    }
}

/// A process to start: program and arguments as separate strings, so nothing is ever parsed by a
/// shell and no prompt can inject a flag or a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    /// Variables set on the process on top of its allowlisted environment (the run id a hook
    /// needs, for example), admitted as given.
    pub env: Vec<(OsString, OsString)>,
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
}

/// What happened in a run, in terms every CLI shares. The loop and the UI see only these.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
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
    /// The CLI refused a tool call for lack of permission.
    PermissionDenied {
        tool: String,
        message: String,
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
    /// An event the driver parsed but has no shared meaning for (status pings, token estimates),
    /// or one the model does not know. Kept so nothing is silently dropped; logged, not shown.
    Other {
        kind: String,
        raw: Value,
    },
}

/// One agent CLI.
pub trait AgentDriver: Send + Sync {
    /// A stable id, e.g. `claude`.
    fn id(&self) -> &'static str;

    /// What this driver supports: models, efforts, access modes and targets (ADR-24).
    fn capabilities(&self) -> DriverCapabilities;

    /// The process to start for `request`. Errors when the CLI cannot honour a request field.
    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String>;

    /// The host variables the CLI needs to log in, beyond the base keys every child gets. The
    /// process runs with an allowlisted environment ([`crate::child_env`]), never the daemon's own.
    fn host_env(&self) -> HostEnv {
        HostEnv::NONE
    }

    /// A decoder for one run's stdout. Per run because some meanings span lines (Claude reports a
    /// usage limit in one event and the failure it caused in a later one).
    fn decoder(&self) -> Box<dyn Decoder>;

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

/// Turns one run's stdout, line by line, into events.
pub trait Decoder: Send {
    /// Events for one line. Non-JSON noise becomes [`AgentEvent::Other`].
    fn decode(&mut self, line: &str) -> Vec<AgentEvent>;
}
