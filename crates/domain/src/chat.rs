//! Chat (ADR-24): conversations with an agent outside a plan run.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    AgentAccountRecord, Attachment, AttachmentId, AutomationId, AutomationRunId, BrowserProfileId,
    ChatGroupId, ChatId, ChatSecretId, ChatTurnId, CheckoutId, JobId, PlanId, RepositoryId,
    SecretAsk, SecretOutcome, TaskId, UnixMillis,
};

/// A stored chat value that is not one of the known names.
#[derive(Debug, thiserror::Error)]
#[error("not a known {what}: {value:?}")]
pub struct ChatParseError {
    what: &'static str,
    value: String,
}

/// Who settled a chat. Stored and sent in snake_case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatSettledBy {
    /// The user settled it.
    User,
    /// The auto-settle sweep, after the chat sat idle.
    Idle,
    /// The auto-settle sweep, after the chat's pull request merged.
    PrMerged,
}

impl ChatSettledBy {
    /// Every value, in declaration order.
    pub const ALL: [Self; 3] = [Self::User, Self::Idle, Self::PrMerged];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Idle => "idle",
            Self::PrMerged => "pr_merged",
        }
    }
}

impl FromStr for ChatSettledBy {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|by| by.as_str() == s)
            .ok_or_else(|| ChatParseError {
                what: "chat settled-by",
                value: s.to_owned(),
            })
    }
}

impl fmt::Display for ChatSettledBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why an imported chat cannot be resumed in place (plan 01a29eb2). Stored and sent in snake_case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportHistoryReason {
    /// The session's folder is no longer on this Mac.
    FolderGone,
    /// The session ran in a subfolder of a checkout.
    Subfolder,
    /// The folder is not a Git repository.
    NotGit,
    /// The session names no folder.
    NoFolder,
}

impl ImportHistoryReason {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FolderGone => "folder_gone",
            Self::Subfolder => "subfolder",
            Self::NotGit => "not_git",
            Self::NoFolder => "no_folder",
        }
    }
}

impl FromStr for ImportHistoryReason {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [
            Self::FolderGone,
            Self::Subfolder,
            Self::NotGit,
            Self::NoFolder,
        ]
        .into_iter()
        .find(|reason| reason.as_str() == s)
        .ok_or_else(|| ChatParseError {
            what: "import history reason",
            value: s.to_owned(),
        })
    }
}

/// Where an imported chat came from: the agent whose session it was, and why it cannot be resumed
/// when it cannot (a history-only chat).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatImport {
    /// The source agent's driver id, such as `claude`.
    pub driver: String,
    /// `None` when the chat resumes in the session's own folder.
    #[serde(default)]
    pub history_reason: Option<ImportHistoryReason>,
}

/// Which chat list to read: the active one, the snoozed one, the settled one or the archived one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatListView {
    /// Neither snoozed, settled nor archived.
    #[default]
    Active,
    /// Snoozed: out of the active list until it wakes, soonest wake first.
    Snoozed,
    /// Settled: out of the active list, still searchable.
    Settled,
    /// Archived: out of every list and out of search.
    Archived,
}

/// How much the agent may do without asking. Stored and sent in camelCase, as v1 names them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatAccess {
    /// A refused tool shows as a PermissionDenied event.
    #[default]
    Supervised,
    AutoAcceptEdits,
    /// The agent's own review approves routine actions and refuses risky ones. Offered only by
    /// an agent whose review a live test proved (OT plan 01a29438, P1).
    Auto,
    FullAccess,
}

impl ChatAccess {
    /// Every mode, in declaration order.
    pub const ALL: [Self; 4] = [
        Self::Supervised,
        Self::AutoAcceptEdits,
        Self::Auto,
        Self::FullAccess,
    ];

    /// Every mode but [`Self::Auto`]: what an agent without a proven review offers.
    pub const WITHOUT_AUTO: [Self; 3] = [Self::Supervised, Self::AutoAcceptEdits, Self::FullAccess];

    /// How much the mode allows: supervised < autoAcceptEdits < auto < fullAccess.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Supervised => 0,
            Self::AutoAcceptEdits => 1,
            Self::Auto => 2,
            Self::FullAccess => 3,
        }
    }

    /// Whether this mode allows more than `ceiling`.
    #[must_use]
    pub const fn exceeds(self, ceiling: Self) -> bool {
        self.rank() > ceiling.rank()
    }

    /// This mode, lowered to `ceiling` when it allows more (a delegated child's permission
    /// ceiling is its parent's mode, plan 01a2344c).
    #[must_use]
    pub const fn capped_at(self, ceiling: Self) -> Self {
        if self.exceeds(ceiling) { ceiling } else { self }
    }

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Supervised => "supervised",
            Self::AutoAcceptEdits => "autoAcceptEdits",
            Self::Auto => "auto",
            Self::FullAccess => "fullAccess",
        }
    }
}

impl FromStr for ChatAccess {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|access| access.as_str() == s)
            .ok_or_else(|| ChatParseError {
                what: "chat access",
                value: s.to_owned(),
            })
    }
}

impl fmt::Display for ChatAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a chat turn is. `Queued` and `Running` are open; the rest are settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TurnStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    /// The daemon died mid-turn; the prompt is not re-run on its own.
    Interrupted,
}

impl TurnStatus {
    /// Every status, in declaration order.
    pub const ALL: [Self; 6] = [
        Self::Queued,
        Self::Running,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
        Self::Interrupted,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "QUEUED",
            Self::Running => "RUNNING",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
            Self::Interrupted => "INTERRUPTED",
        }
    }

    /// Whether the turn is over.
    #[must_use]
    pub const fn is_settled(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

impl FromStr for TurnStatus {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| ChatParseError {
                what: "turn status",
                value: s.to_owned(),
            })
    }
}

impl fmt::Display for TurnStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One model a driver offers, by the id its CLI takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    /// What the CLI's model flag takes (`opus`).
    pub id: String,
    /// What the composer shows (`Opus`).
    pub name: String,
    /// Whether the composer preselects it.
    pub is_default: bool,
    /// The model's context window in tokens, when the driver knows it. The fallback until a turn
    /// reports the real one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// A model the user added and then removed: kept so that a chat, plan or automation using it
    /// stays valid and shows its id. No picker offers it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

impl ModelOption {
    /// Whether a picker lists it while `selected` is its choice: a removed model only when it is
    /// the choice.
    #[must_use]
    pub fn offered(&self, selected: Option<&str>) -> bool {
        !self.removed || selected == Some(self.id.as_str())
    }
}

/// Token counts for one model call, or the sum over a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

impl TokenUsage {
    /// The prompt size of one call: input plus cache read plus cache creation. Meaningful for a
    /// single call's usage, not for a turn's sum.
    #[must_use]
    pub const fn prompt_tokens(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }
}

/// The default permission modes new threads start in (plan 01a29438): the global
/// `chat.defaultAccess` and each repository's own or its project's. The one place the rule lives, so otd and the
/// composer's preview of it cannot disagree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessDefaults {
    pub global: Option<ChatAccess>,
    /// Only the repositories that override the global value, themselves or through their project.
    pub repositories: Vec<RepositoryAccessDefault>,
}

/// A repository's default, its own or its project's; `None` sets none there, whatever the global
/// one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryAccessDefault {
    pub repository_id: RepositoryId,
    pub access: Option<ChatAccess>,
    /// The repository stores none itself: this is the value of the project it follows.
    #[serde(default)]
    pub from_project: bool,
}

/// Which setting a new thread's default came from.
/// The most specific first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AccessDefaultSource {
    Repository,
    Project,
    Global,
}

impl AccessDefaults {
    /// The default for a new thread in `repositories`: each one's own, else its
    /// project's, else the global one, and the lowest of those. `None` when nothing is set.
    #[must_use]
    pub fn resolve(
        &self,
        repositories: &[RepositoryId],
    ) -> Option<(ChatAccess, AccessDefaultSource)> {
        let global = self
            .global
            .map(|access| (access, AccessDefaultSource::Global));
        if repositories.is_empty() {
            return global;
        }
        repositories
            .iter()
            .filter_map(|id| {
                match self.repositories.iter().find(|r| r.repository_id == *id) {
                    Some(own) => own.access.map(|access| {
                        let source = if own.from_project {
                            AccessDefaultSource::Project
                        } else {
                            AccessDefaultSource::Repository
                        };
                        (access, source)
                    }),
                    None => global,
                }
            })
            // On a tie the more specific reason is named: the repository's, then the project's.
            .min_by_key(|(access, source)| (access.rank(), *source))
    }
}

/// What one agent driver supports, in terms no CLI owns (ADR-24). The composer offers only what
/// this lists, so a new driver brings its own table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverCapabilities {
    /// The driver's stable id, such as `claude`.
    pub id: String,
    /// What the composer shows, such as `Claude Code`.
    pub name: String,
    pub models: Vec<ModelOption>,
    /// The efforts in the CLI's own vocabulary, lowest first.
    pub efforts: Vec<String>,
    /// The effort the composer preselects; one of `efforts`, or empty when `efforts` is (a CLI with
    /// no effort setting, such as Cursor, whose model id names it).
    pub default_effort: String,
    /// The access modes the driver can honour.
    pub access_modes: Vec<ChatAccess>,
    /// The most targets (checkouts) one turn may name.
    pub max_targets: u32,
    /// Whether a chat needs at least one target.
    pub target_required: bool,
    /// Whether the driver can start a new session from a copy of an existing one (`chat.fork`).
    #[serde(default)]
    pub fork: bool,
    /// Whether the driver can ask the host before a tool call the access mode does not allow, and
    /// wait for the answer, instead of refusing it. A driver without it keeps refusing.
    #[serde(default)]
    pub permission_prompts: bool,
    /// Whether a message can be handed to a running turn without stopping it (`chat.steer`).
    /// Some drivers can only in some runs, and refuse the others there.
    #[serde(default)]
    pub steer: bool,
    /// Whether the CLI compacts a session itself (Claude Code's `/compact`), keeping its id. Without
    /// it `chat.compact` asks the agent for a summary and starts a new session seeded with it.
    #[serde(default)]
    pub native_compact: bool,
    /// Whether the driver can pre-allow specific shell commands for a run (Claude's
    /// `--allowedTools "Bash(<pattern>)"`), so a headless run does not refuse them. Only a driver
    /// that has it is handed [`RunRequest::allowed_commands`]; an automation naming commands is
    /// refused at save for one that has not.
    #[serde(default)]
    pub allowed_commands: bool,
    /// Whether the driver can keep the CLI from loading named skills (OT plan 01a23a7f; Claude's
    /// `--disallowedTools "Skill(<name>)"`). Only a driver that has it is handed a run's hidden
    /// skills; a run on one without it warns that they may still load.
    #[serde(default)]
    pub hide_skills: bool,
    /// Whether the driver can run a session in which no tool works (Claude's `--tools ""`), for a
    /// run that only writes text. A driver without it runs such a request with its usual tools.
    #[serde(default)]
    pub no_tools: bool,
    /// Whether the driver can take OpenThrottle's MCP servers for a run (Claude's `--mcp-config`,
    /// Codex's `-c mcp_servers={...}`). Only a driver that has it is handed
    /// [`RunRequest::mcp`]; the composer's Browser switch stays off for one that has not, since
    /// the browser is an MCP server.
    #[serde(default)]
    pub mcp: bool,
    /// Whether the driver can hand the agent images sent with a turn (plan b8f7f54e; Claude reads
    /// staged files, Codex takes `--image`). The composer hides its attach button without it, and
    /// `chat.send` refuses attachments.
    #[serde(default)]
    pub images: bool,
    /// Whether the driver can tell which steps a subagent the agent started itself made, from its
    /// stream or from the records the CLI keeps of it, so each gets a read-only child thread
    /// (Claude Code, Copilot, Codex, OpenCode, Grok, Antigravity, Goose and Hermes). Without it whatever the CLI
    /// reports of a subagent stays in the starting thread's timeline.
    #[serde(default)]
    pub native_subagents: bool,
}

impl DriverCapabilities {
    /// The model a new chat, turn or automation starts with: the preselected one, else the first
    /// that was not removed.
    #[must_use]
    pub fn default_model(&self) -> Option<&ModelOption> {
        let mut models = self.models.iter().filter(|model| !model.removed);
        let first = models.clone().next();
        models.find(|model| model.is_default).or(first)
    }

    /// The effort a new chat, turn or automation starts with: [`Self::default_effort`], or none for a
    /// driver that lists no efforts.
    #[must_use]
    pub fn preselected_effort(&self) -> Option<String> {
        Some(self.default_effort.clone()).filter(|effort| !effort.is_empty())
    }

    /// The mode a saved or inherited `wanted` runs in on this driver: itself when offered, else the
    /// highest offered mode below it, and never a higher one. `None` when nothing at or below it
    /// is offered (Goose offers only full access), so the caller refuses rather than widen
    /// (OT plan 01a29438, P1).
    #[must_use]
    pub fn access_for(&self, wanted: ChatAccess) -> Option<ChatAccess> {
        ChatAccess::ALL
            .into_iter()
            .rev()
            .filter(|access| !access.exceeds(wanted))
            .find(|access| self.access_modes.contains(access))
    }

    /// The mode the composer falls back to when the chosen one is not offered: the one that
    /// allows least. That is full access for a driver with nothing less (Goose).
    #[must_use]
    pub fn least_access(&self) -> ChatAccess {
        ChatAccess::ALL
            .into_iter()
            .find(|access| self.access_modes.contains(access))
            .unwrap_or_default()
    }

    /// The most access this driver offers that does not exceed `limit`, or none when every mode it
    /// offers allows more. A thread moved to this driver never gets more access than it had.
    #[must_use]
    pub fn most_access_within(&self, limit: ChatAccess) -> Option<ChatAccess> {
        ChatAccess::ALL
            .into_iter()
            .rev()
            .find(|access| self.access_modes.contains(access) && !access.exceeds(limit))
    }
}

/// A pull request a chat opened in one repository (OT plan a2a61f62, decision 12). A chat has at
/// most one per repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPullRequest {
    pub repository_id: RepositoryId,
    /// The pull request's web address, such as `https://github.com/<owner>/<repo>/pull/<n>`.
    pub url: String,
    /// The forge's number for it; none when only its URL is known.
    #[serde(default)]
    pub number: Option<i64>,
    /// When the forge reported it merged (OT plan 700f39eb); none until then.
    #[serde(default)]
    pub merged_at: Option<UnixMillis>,
}

/// A chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    /// Once true, the title is no longer derived from the first prompt.
    pub title_set_by_user: bool,
    pub pinned: bool,
    /// Where a pinned chat sits among the pinned ones, smallest first; none when it is not pinned
    /// (and for a pin from before the order existed, which sorts last).
    #[serde(default)]
    pub pin_order: Option<i64>,
    /// The agent driver, such as `claude`.
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: ChatAccess,
    /// Registered checkout ids, ordered; the first is the working directory.
    pub targets: Vec<CheckoutId>,
    /// The folder holding the chat's per-repository worktrees, when it runs in several (OT plan
    /// a2a61f62, decision 8): the agent's working directory, with `targets` the worktrees inside
    /// it. With no `targets` it is a folder of the chat's own ([`Self::own_folder`]). `None` for
    /// every other chat.
    #[serde(default)]
    pub thread_folder: Option<String>,
    /// The driver's session id the next turn resumes: the latest [`AgentSession`]'s, once the CLI
    /// has reported one. None for a chat that has not run yet, and after `/clear` until the next
    /// turn starts a session.
    pub resume_session_id: Option<String>,
    /// The automation that made this chat, when one did.
    #[serde(default)]
    #[serde(alias = "scheduleId")]
    pub automation_id: Option<AutomationId>,
    /// Set while the chat is soft-deleted.
    pub deleted_at: Option<UnixMillis>,
    /// Set while the chat is archived: out of the default list, in the archived one. Archiving
    /// does not move `updated_at`; a new user turn clears it.
    #[serde(default)]
    pub archived_at: Option<UnixMillis>,
    /// Set while the chat is settled: out of the active list, in the settled one, still searchable.
    /// Never set together with `archived_at`. Does not move `updated_at`; any send clears it.
    #[serde(default)]
    pub settled_at: Option<UnixMillis>,
    /// Who settled the chat; `None` while it is not settled.
    #[serde(default)]
    pub settled_by: Option<ChatSettledBy>,
    /// Set while the chat is snoozed: out of the active list, in the snoozed one, still searchable.
    /// Never set together with `settled_at` or `archived_at`. Keeps `pinned` and the group. Does
    /// not move `updated_at`; any send clears it.
    #[serde(default)]
    pub snoozed_at: Option<UnixMillis>,
    /// When the snooze ends on its own; `None` on a snoozed chat means not until something else
    /// wakes it, and always `None` on one that is not snoozed.
    #[serde(default)]
    pub snoozed_until: Option<UnixMillis>,
    /// When a snooze last ended on its wake time. Never moves `updated_at`; see
    /// [`Self::listed_at`].
    #[serde(default)]
    pub woke_at: Option<UnixMillis>,
    /// When the daemon resumes the chat after a usage limit (`chat.resumeAtReset`, or by itself with
    /// `chat.autoResume` on): it sends [`RESUME_PROMPT`] as a new turn then, once. Any send, an
    /// archive or a delete drops it first; `None` when no resume is pending.
    #[serde(default)]
    pub resume_at: Option<UnixMillis>,
    /// Whether the auto-settle sweep may settle this chat.
    #[serde(default = "default_auto_settle")]
    pub auto_settle: bool,
    /// Whether the thread has the browser toolset (`ot-mcp --browser`). Off until the user turns
    /// it on for this thread; an agent cannot.
    #[serde(default)]
    pub browser: bool,
    /// The browser profile the thread's browser uses (plan 01a27bad-f70c): its agent's and its
    /// Browser pane's. `None` uses the default profile, and so does a thread whose profile was
    /// deleted.
    #[serde(default)]
    pub browser_profile_id: Option<BrowserProfileId>,
    /// Whether the thread's agent may use simulators, emulators and phones (plan 01a2a1bd). Off
    /// until the user turns it on for this thread; an agent cannot. It does nothing while the
    /// setting `devices.agentsAllowed` is off.
    #[serde(default)]
    pub devices: bool,
    /// A turn settled since the user last looked: set when a turn ends, cleared by `chat.send`
    /// and `chat.markRead`, set by `chat.markUnread`. Never moves `updated_at`.
    #[serde(default)]
    pub unread: bool,
    /// The chat this one was forked from, when it was.
    #[serde(default)]
    pub forked_from_chat_id: Option<ChatId>,
    /// The chat whose agent delegated this one (`delegate_chat` or `delegate_task`, plans 01a2344c and 01a25266), when one did. A
    /// child is an ordinary chat otherwise: its own timeline, and the user can type into it.
    #[serde(default)]
    pub parent_chat_id: Option<ChatId>,
    /// The command run whose script started this chat (plan 735b50a9, C11), or started the chat
    /// that delegated it. Such a chat shows under its run, stays out of the thread list and its
    /// counts unless it needs the user, and has the access its automation allows at most.
    #[serde(default)]
    pub command_run_id: Option<AutomationRunId>,
    /// Whether this chat is one of its parent's agent's own subagents (OT plan 95d8cd91, P8): a
    /// read-only thread of what the CLI ran inside the parent's turn, not a delegated chat.
    /// Nothing can be sent to it; it stays out of the thread list, the unread counts, the archive
    /// guard and the settle sweep, and goes with its parent.
    #[serde(default)]
    pub native_subagent: bool,
    /// The plan this chat belongs to, when it is a plan's chat: one per plan, shared by the plan
    /// screen and all its task screens.
    #[serde(default)]
    pub plan_id: Option<PlanId>,
    /// The chat's pull requests, at most one per repository (OT plan a2a61f62): the ones opened
    /// from the changes view, and the one a turn's agent opened, which the daemon detects when the
    /// turn settles. Oldest first; empty until one exists.
    #[serde(default)]
    pub pull_requests: Vec<ChatPullRequest>,
    /// Repositories added to the chat's thread that wait for its next turn (OT plan a2a61f62,
    /// decision 11): each gets its worktree, or joins the targets, when that turn starts. Oldest
    /// first; empty when none are queued.
    #[serde(default)]
    pub pending_repository_ids: Vec<RepositoryId>,
    /// The sidebar group the chat sits in. Never set together with `pinned`. Changing it does not
    /// move `updated_at`.
    #[serde(default)]
    pub group_id: Option<ChatGroupId>,
    /// Set on a chat imported from an agent's own session files (plan 01a29eb2).
    #[serde(default)]
    pub imported: Option<Box<ChatImport>>,
    pub created_at: UnixMillis,
    /// Moves only when a turn starts or ends.
    pub updated_at: UnixMillis,
}

/// The prompt of the turn otd queues after a restart cut a turn off, in the same agent session
/// (`chat.continueAfterRestart`).
pub const RESTART_RESUME_PROMPT: &str =
    "OpenThrottle restarted while you were working. Continue where you left off.";

/// How long after a turn was cut off otd may still continue it.
pub const RESTART_RESUME_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// What a resume after a usage limit asks the agent: an automation run's continuation and an
/// interactive thread's Resume (plan 01a29ab9, decision 7) send the same text.
pub const RESUME_PROMPT: &str = "The usage limit has reset. Continue the previous run from where it stopped, and finish the task.";

/// How long after a usage limit's reset a resume starts.
pub const RESUME_DELAY_MS: i64 = 60_000;
/// A reset further away than this is a weekly window: nothing resumes at it.
pub const MAX_RESET_AHEAD_MS: i64 = 24 * 60 * 60_000;

/// When "Resume at reset" would resume a thread whose limit lifts at `resets_at` (Unix seconds,
/// as the agent reports it): [`RESUME_DELAY_MS`] after the reset. `None` when the reset is unknown,
/// has already passed (resume now instead) or is more than [`MAX_RESET_AHEAD_MS`] away.
#[must_use]
pub fn resume_at_reset(resets_at: Option<i64>, now: UnixMillis) -> Option<UnixMillis> {
    let reset_ms = resets_at?.saturating_mul(1000);
    let until = reset_ms.saturating_sub(now.0);
    (until > 0 && until <= MAX_RESET_AHEAD_MS)
        .then(|| UnixMillis(reset_ms.saturating_add(RESUME_DELAY_MS)))
}

const fn default_auto_settle() -> bool {
    true
}

#[cfg(test)]
mod resume_tests {
    use super::*;

    #[test]
    fn resume_at_reset_is_a_minute_after_a_reset_within_a_day() {
        let now = UnixMillis(1_000_000_000_000);
        let secs = |ms: i64| Some((now.0 + ms) / 1000);
        assert_eq!(
            resume_at_reset(secs(3_600_000), now),
            Some(UnixMillis(now.0 + 3_600_000 + RESUME_DELAY_MS))
        );
        assert!(resume_at_reset(secs(MAX_RESET_AHEAD_MS), now).is_some());
        assert_eq!(resume_at_reset(secs(MAX_RESET_AHEAD_MS + 1000), now), None);
        assert_eq!(resume_at_reset(secs(-1000), now), None, "already reset");
        assert_eq!(resume_at_reset(None, now), None, "unknown");
    }
}

impl Chat {
    /// The folder the chat works in when that is no repository's: a triage's (plan 01a2c5bb). It
    /// takes no targets.
    #[must_use]
    pub fn own_folder(&self) -> Option<&str> {
        self.thread_folder
            .as_deref()
            .filter(|_| self.targets.is_empty())
    }

    /// The time the active list orders the chat by: the later of `updated_at` and `woke_at`, so a
    /// chat whose snooze just ran out is easy to find.
    #[must_use]
    pub fn listed_at(&self) -> UnixMillis {
        self.woke_at
            .map_or(self.updated_at, |woke| self.updated_at.max(woke))
    }

    /// The address of the chat's first (oldest) pull request: what the apps show where they have
    /// room for one link, until they list every repository's.
    #[must_use]
    pub fn first_pull_request_url(&self) -> Option<&str> {
        self.pull_requests.first().map(|pr| pr.url.as_str())
    }
}

/// The longest a chat group's name may be, in characters.
pub const CHAT_GROUP_NAME_MAX: usize = 80;

/// A user-defined group in the chat sidebar. Groups show in ascending `sort_order`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGroup {
    pub id: ChatGroupId,
    /// Trimmed, 1 to [`CHAT_GROUP_NAME_MAX`] characters.
    pub name: String,
    pub sort_order: i64,
    /// A pinned group sorts before every unpinned one; `sort_order` orders within each part.
    #[serde(default)]
    pub pinned: bool,
    /// How many threads show in the group (not settled, archived or deleted), as of this answer.
    #[serde(default)]
    pub thread_count: u32,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// What a chat needs from the user, derived by the daemon so every client shows the same thing.
/// A waiting agent outranks a working one: `NeedsInput` and `NeedsApproval` are only ever set
/// while a turn runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatAttention {
    /// Nothing in flight.
    #[default]
    Idle,
    /// A turn is running or about to, and needs nothing from the user.
    Working,
    /// The running turn waits on a tool-permission prompt.
    NeedsApproval,
    /// The running turn waits on the answer to a clarifying question.
    NeedsInput,
}

impl ChatAttention {
    /// The state a chat is in, from whether a turn is in flight and what its running turn
    /// waits on. An open question wins over an open prompt: both wait on the user, and a
    /// question cannot be answered from a glance.
    #[must_use]
    pub const fn derive(in_flight: bool, open_prompt: bool, open_question: bool) -> Self {
        match (in_flight, open_question, open_prompt) {
            (false, _, _) => Self::Idle,
            (true, true, _) => Self::NeedsInput,
            (true, false, true) => Self::NeedsApproval,
            (true, false, false) => Self::Working,
        }
    }

    /// Whether the chat waits on the user.
    #[must_use]
    pub const fn is_waiting(self) -> bool {
        matches!(self, Self::NeedsApproval | Self::NeedsInput)
    }

    /// Words for it, as a window title or a row shows them; empty when idle.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Working => "Working",
            Self::NeedsApproval => "Needs approval",
            Self::NeedsInput => "Needs input",
        }
    }
}

/// Why a chat's agent session ended and the next began (plan 01a2344c).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionEnd {
    /// `/clear`: the next session starts with no context.
    Cleared,
    /// The CLI was restarted to load new skills, plugins or MCP servers; the next session resumes
    /// the same driver session in a new process.
    Restarted,
    /// `/compact`: the context was shrunk to a summary, natively or by reseeding a new session.
    Compacted,
    /// The thread moved to another agent: the next session runs under a different driver and
    /// starts from the thread's handoff history.
    Switched,
    /// The thread was forked from another by the agent's own fork: the fork's first session
    /// starts from a copy of the source's whole context.
    Forked,
    /// The thread was forked from another whose agent cannot fork (or has no session to): the
    /// fork's first session starts from the thread's handoff history, a shortened one.
    ForkedWithHistory,
    /// The conversation outgrew the model's context window: the next session starts from the
    /// thread's handoff history, a shortened one.
    ContextFull,
    /// Edit from here hid the later messages: the next session starts from the thread's handoff
    /// history of the ones still shown.
    Rewound,
}

impl AgentSessionEnd {
    pub const ALL: [Self; 8] = [
        Self::Cleared,
        Self::Restarted,
        Self::Compacted,
        Self::Switched,
        Self::Forked,
        Self::ForkedWithHistory,
        Self::ContextFull,
        Self::Rewound,
    ];

    /// The stored form, `chat_sessions.end_reason`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cleared => "cleared",
            Self::Restarted => "restarted",
            Self::Compacted => "compacted",
            Self::Switched => "switched",
            Self::Forked => "forked",
            Self::ForkedWithHistory => "forkedWithHistory",
            Self::ContextFull => "contextFull",
            Self::Rewound => "rewound",
        }
    }
}

impl FromStr for AgentSessionEnd {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, ChatParseError> {
        Self::ALL
            .into_iter()
            .find(|end| end.as_str() == s)
            .ok_or_else(|| ChatParseError {
                what: "session end reason",
                value: s.to_owned(),
            })
    }
}

/// One agent session of a chat. A chat holds a sequence of them: the latest is the one the next
/// turn resumes, and each earlier one says why it ended. Turns with a `seq` above
/// [`Self::after_turn_seq`] belong to this session, up to the next session's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSession {
    pub chat_id: ChatId,
    /// 1, 2, 3 ... within the chat.
    pub seq: i64,
    /// The driver's session id, once the CLI has reported one.
    pub session_id: Option<String>,
    /// The chat's last turn `seq` when this session began; 0 for the first session.
    pub after_turn_seq: i64,
    pub started_at: UnixMillis,
    /// Set with `end_reason` when the session ended.
    pub ended_at: Option<UnixMillis>,
    pub end_reason: Option<AgentSessionEnd>,
    /// For a session a compaction began, the summary of the one before it.
    #[serde(default)]
    pub summary: Option<String>,
    /// The turn `chat.compact` sent to compact this session, while that is pending or once it ran.
    #[serde(default)]
    pub compact_turn_seq: Option<i64>,
    /// The driver that runs this session (`claude`). A session id belongs to it alone: another
    /// CLI never resumes it. Empty only in a value from an older daemon.
    #[serde(default)]
    pub driver: String,
}

/// A chat as the sidebar shows it: the row plus whether a turn is in flight and what it needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatListItem {
    pub chat: Chat,
    /// A turn is running, or queued with its job written (about to run).
    pub running: bool,
    /// What the chat needs from the user (`chat.list`, `chat.get`, the `chatChanged` stream).
    #[serde(default)]
    pub attention: ChatAttention,
    /// What the list row says beyond the chat itself: the latest turn's end, the
    /// line about what the agent is doing or asking, and where the chat works. Derived by the
    /// daemon on read, never stored; empty where the daemon did not look (`chat.children`).
    #[serde(default, skip_serializing_if = "ChatRowDetail::is_empty")]
    pub detail: ChatRowDetail,
}

/// How `chat.list` orders chats. Pinned chats still come first in the active list, whatever the
/// sort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatSort {
    /// Most recent activity first (the settled list: most recently settled first).
    #[default]
    Updated,
    /// Newest created first.
    Created,
    /// Title A to Z, ignoring case.
    Title,
}

/// The state a thread is in, derived from what the daemon already has (no stored status):
/// `chat.list` filters by it and `chat.counts` counts it. Archived and deleted chats have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatState {
    /// An open question or permission request (its own turn's, or a chat it delegated), or a
    /// turn that failed or was lost and has not been looked at since (the chat is still unread).
    NeedsYou,
    /// A turn is in flight and needs nothing.
    Working,
    /// Nothing needs you and nothing runs; the latest turn finished, the chat is not settled and
    /// it changed files the user has not looked at (or that changed again since).
    ToReview,
    /// Nothing pending: settled chats are idle too.
    Idle,
}

impl ChatState {
    /// The name `chat_states.state` stores in its view.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::Working => "working",
            Self::ToReview => "to_review",
            Self::Idle => "idle",
        }
    }
}

/// What narrows and orders a `chat.list` page, besides the list (`view`) it reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatListFilter {
    /// Only chats in this derived state.
    #[serde(default)]
    pub state: Option<ChatState>,
    /// Only chats this text is part of, ignoring case: the title, a branch of the chat's targets,
    /// one of its pull requests (URL, `owner/repo#n` or `#n`) or the name of one of its projects
    /// (OT plan 01a29ab9, decision 4). Blank keeps every chat. Named `title` on the wire, as it
    /// was when it matched only the title, so older clients keep working.
    #[serde(default)]
    pub title: Option<String>,
    /// Only chats working in a repository of this project.
    #[serde(default)]
    pub project_id: Option<crate::ProjectId>,
    /// Only chats with a target that is a checkout of this repository.
    #[serde(default)]
    pub repository_id: Option<crate::RepositoryId>,
    #[serde(default)]
    pub sort: ChatSort,
}

/// How many chats each tab of the thread list holds (`chat.counts`), under the same title and
/// project filter as `chat.list` but whatever its state filter. Deleted chats are never counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCounts {
    /// Everything not archived: snoozed and settled chats included.
    pub active: u32,
    pub needs_you: u32,
    pub working: u32,
    pub to_review: u32,
    pub idle: u32,
    /// The snoozed chats, counted in `active` and their state too.
    #[serde(default)]
    pub snoozed: u32,
    pub archived: u32,
}

/// What `chat.bulk` does to every chat it is given: the same as the one-chat method it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatBulkAction {
    /// `chat.archive`, without cancelling delegated chats.
    Archive,
    /// `chat.settle`.
    Settle,
    /// `chat.unsettle`.
    Unsettle,
    /// `chat.snooze` with the call's `until` (null is until something wakes them).
    Snooze,
    /// `chat.wake`.
    Wake,
    /// `chat.setGroup` with the call's `groupId` (null takes the chats out of their group).
    SetGroup,
    /// `chat.markRead`.
    MarkRead,
    /// `chat.delete` (a soft delete).
    Delete,
}

/// A chat `chat.bulk` left unchanged, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatBulkFailure {
    pub id: ChatId,
    pub message: String,
}

/// What `chat.bulk` did: the chats it changed, as they are now, and those it did not, in the
/// order they were given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatBulkResult {
    pub changed: Vec<Chat>,
    pub failed: Vec<ChatBulkFailure>,
}

/// What kind of line a row's [`ChatActivity`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatActivityKind {
    /// The tool the running turn called last.
    Tool,
    /// A tool-permission prompt waits: `tool` and its command or target.
    Approval,
    /// A clarifying question waits: `text` is its first question. A secret the agent asked for is
    /// one too: `text` names it.
    Question,
    /// The latest turn finished: `text` is the start of what it said.
    Outcome,
    /// The latest turn failed, or the daemon died mid-turn (`lost`).
    Failure,
}

/// One line about what a thread's agent is doing or asking, for its list row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatActivity {
    pub kind: ChatActivityKind,
    /// The tool, for [`ChatActivityKind::Tool`] and [`ChatActivityKind::Approval`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// The tool's target or command, the question, or the outcome: one line, already trimmed.
    pub text: String,
    /// The turn was lost (the daemon died mid-turn), for [`ChatActivityKind::Failure`].
    #[serde(default)]
    pub lost: bool,
}

/// The longest a row's one line runs, in characters.
const ACTIVITY_MAX: usize = 140;

/// The first non-blank line of `text`, trimmed and cut to [`ACTIVITY_MAX`] characters.
fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() > ACTIVITY_MAX {
        let cut: String = line.chars().take(ACTIVITY_MAX - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        line.to_owned()
    }
}

/// What a tool call acts on, from its input: the first of its command, file, pattern, address,
/// query or description the input names.
fn tool_target(input: &serde_json::Value) -> String {
    [
        "command",
        "file_path",
        "path",
        "notebook_path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ]
    .iter()
    .find_map(|key| input.get(key).and_then(serde_json::Value::as_str))
    .map(one_line)
    .unwrap_or_default()
}

impl ChatActivity {
    /// The line of a running turn: `tool` and what its input acts on.
    #[must_use]
    pub fn tool(tool: &str, input: &serde_json::Value) -> Self {
        Self {
            kind: ChatActivityKind::Tool,
            tool: Some(tool.to_owned()),
            text: tool_target(input),
            lost: false,
        }
    }

    /// The line of a chat waiting on a tool prompt: the tool and its target, else the blocked
    /// path, else the agent's own description of the call.
    #[must_use]
    pub fn approval(
        tool: &str,
        input: &serde_json::Value,
        description: Option<&str>,
        blocked_path: Option<&str>,
    ) -> Self {
        let text = Some(tool_target(input))
            .filter(|target| !target.is_empty())
            .or_else(|| blocked_path.map(one_line))
            .or_else(|| description.map(one_line))
            .unwrap_or_default();
        Self {
            kind: ChatActivityKind::Approval,
            tool: Some(tool.to_owned()),
            text,
            lost: false,
        }
    }

    /// The line of a chat that waits on a delegated chat's prompt or question.
    #[must_use]
    pub fn waiting_on_a_child() -> Self {
        Self {
            kind: ChatActivityKind::Approval,
            tool: None,
            text: "An agent it delegated to is waiting for you".to_owned(),
            lost: false,
        }
    }

    /// The line of a chat waiting on a question.
    #[must_use]
    pub fn question(question: &str) -> Self {
        Self {
            kind: ChatActivityKind::Question,
            tool: None,
            text: one_line(question),
            lost: false,
        }
    }

    /// The line of a chat waiting on a secret its agent asked for.
    #[must_use]
    pub fn secret(name: &str) -> Self {
        Self::question(&format!("Wants a secret: {name}"))
    }

    /// The line of an idle chat: how its latest turn ended, with the turn's outcome text. `None`
    /// before the first turn.
    #[must_use]
    pub fn outcome(latest: Option<TurnStatus>, outcome: Option<&str>) -> Option<Self> {
        let text = outcome.map(one_line).unwrap_or_default();
        match latest? {
            status @ (TurnStatus::Completed | TurnStatus::Cancelled) => Some(Self {
                kind: ChatActivityKind::Outcome,
                tool: None,
                text: if text.is_empty() && status == TurnStatus::Cancelled {
                    "Stopped".to_owned()
                } else {
                    text
                },
                lost: false,
            }),
            status @ (TurnStatus::Failed | TurnStatus::Interrupted) => Some(Self {
                kind: ChatActivityKind::Failure,
                tool: None,
                text,
                lost: status == TurnStatus::Interrupted,
            }),
            TurnStatus::Queued | TurnStatus::Running => None,
        }
    }
}

/// Where a thread works: the project of its first checkout's repository (the repository's own
/// name when no project holds it) and that checkout's branch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPlace {
    #[serde(default)]
    pub project: Option<String>,
    /// The project holding that repository (the first by name when several do); none when no
    /// project does. `project` is a display name and can repeat, so group by this.
    #[serde(default)]
    pub project_id: Option<crate::ProjectId>,
    #[serde(default)]
    pub branch: Option<String>,
}

/// The derived extras of a list row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRowDetail {
    /// How the chat's latest turn stands; none before its first turn.
    #[serde(default)]
    pub latest_turn: Option<TurnStatus>,
    #[serde(default)]
    pub activity: Option<ChatActivity>,
    #[serde(default)]
    pub place: Option<ChatPlace>,
    /// How many changed files the daemon last saw the chat make that the user has not looked at
    /// (no mark, or a mark of an older version of the file). Zero for a chat with none.
    #[serde(default)]
    pub unreviewed_files: u32,
    /// How many chats below this one (delegated by it, or by them, up to 32 levels) have a turn
    /// in flight. Not the chat's own turn: [`ChatListItem::running`] is that.
    #[serde(default)]
    pub running_below: u32,
}

impl ChatRowDetail {
    /// Whether it says nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.latest_turn.is_none()
            && self.activity.is_none()
            && self.place.is_none()
            && self.unreviewed_files == 0
            && self.running_below == 0
    }
}

/// Where a delegated child stands, as the parent's Agents list and child card show it (plan
/// 01a2344c): what it needs from the user while a turn is in flight, else how its latest turn ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChildState {
    /// No turn has run yet.
    #[default]
    Idle,
    /// A turn is running or about to.
    Running,
    /// The running turn waits on the user: a tool prompt or a question.
    Waiting,
    /// The latest turn finished.
    Completed,
    /// The latest turn failed or was interrupted.
    Failed,
    /// The latest turn was stopped.
    Cancelled,
}

impl ChildState {
    /// The state from the child's attention and its latest turn's status.
    #[must_use]
    pub const fn derive(attention: ChatAttention, latest: Option<TurnStatus>) -> Self {
        if attention.is_waiting() {
            return Self::Waiting;
        }
        if !matches!(attention, ChatAttention::Idle) {
            return Self::Running;
        }
        match latest {
            None | Some(TurnStatus::Queued) => Self::Idle,
            Some(TurnStatus::Running) => Self::Running,
            Some(TurnStatus::Completed) => Self::Completed,
            Some(TurnStatus::Failed | TurnStatus::Interrupted) => Self::Failed,
            Some(TurnStatus::Cancelled) => Self::Cancelled,
        }
    }

    /// Whether the child is still working (running or waiting on the user).
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }

    /// Words for it, as the Agents list shows them.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Running => "Running",
            Self::Waiting => "Needs you",
            Self::Completed => "Done",
            Self::Failed => "Failed",
            Self::Cancelled => "Stopped",
        }
    }
}

/// The event kind a chat gets when a chat it delegated (or one below that) asks for a tool's
/// permission or a question's answer, or has it answered (plan 01a2344c): the approval bubbles up,
/// labelled with the child. Its payload is a [`ChildRequest`]. The answer still goes to the child
/// (`chat.permission.respond` / `chat.question.answer` with the child's chat and turn).
pub const CHILD_REQUEST_EVENT: &str = "childRequest";

/// The payload of a `childRequest` event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildRequest {
    pub child_chat_id: ChatId,
    /// The child's title when the event was written, to label the prompt with.
    pub child_title: String,
    pub child_turn_id: ChatTurnId,
    /// The child's own `permissionRequested`, `permissionResolved`, `questionAsked` or
    /// `questionAnswered` event.
    pub event: ChatAgentEvent,
}

/// The event kind a chat's transcript gets when its agent starts a subagent of its own (OT plan
/// 95d8cd91, P8): a card that opens the subagent's read-only thread. Its payload is a
/// [`SubagentStarted`]. A subagent that starts another puts the card in the first one's thread.
pub const SUBAGENT_STARTED_EVENT: &str = "subagentStarted";

/// The payload of a `subagentStarted` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentStarted {
    pub child_chat_id: ChatId,
    /// The subagent's name, as its agent described the task.
    pub title: String,
}

/// The event kind that closes the card of a [`SubagentStarted`]: how the subagent ended. Its
/// payload is a [`SubagentEnded`].
pub const SUBAGENT_ENDED_EVENT: &str = "subagentEnded";

/// The payload of a `subagentEnded` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEnded {
    pub child_chat_id: ChatId,
    /// `completed`, `failed` or `cancelled`.
    pub state: ChildState,
    /// The tool calls it made.
    pub steps: u32,
}

/// One delegated child of a chat, as `chat.children` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatChild {
    pub item: ChatListItem,
    pub state: ChildState,
    /// How the latest turn ended, in a line (a failure's cause); none while it runs.
    #[serde(default)]
    pub outcome: Option<String>,
}

/// The title a chat gets from its first prompt: whitespace collapsed, cut to at most
/// [`DERIVED_TITLE_MAX`] characters at a word boundary (a single longer word is cut mid-word).
/// Empty when the prompt has no words.
#[must_use]
pub fn derive_title(prompt: &str) -> String {
    let mut title = String::new();
    for word in prompt.split_whitespace() {
        let extra = usize::from(!title.is_empty()) + word.chars().count();
        if title.chars().count() + extra > DERIVED_TITLE_MAX {
            if title.is_empty() {
                title.extend(word.chars().take(DERIVED_TITLE_MAX));
            }
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    title
}

/// The longest derived chat title, in characters.
pub const DERIVED_TITLE_MAX: usize = 80;

/// What a caller supplies to create a chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewChat {
    #[serde(default)]
    pub id: Option<ChatId>,
    pub title: String,
    /// True when the user named it; false for a title derived from the prompt.
    #[serde(default)]
    pub title_set_by_user: bool,
    pub driver: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub access: ChatAccess,
    #[serde(default)]
    pub targets: Vec<CheckoutId>,
}

/// What a turn is about: the plan the user is looking at, and the task on a task screen. The
/// runner names them to the agent when the turn starts (ADR-24, plan chat).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSubject {
    pub plan_id: PlanId,
    #[serde(default)]
    pub task_id: Option<TaskId>,
}

/// What a stored turn is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatTurnKind {
    /// A prompt and its run.
    #[default]
    Prompt,
    /// Added by `chat.rewind` (OT plan a2a61f62, decision 17): settled at once, no job, no run.
    /// Its `prompt` says what the rewind did; the turns before it are as they were.
    RewindMarker,
}

impl ChatTurnKind {
    /// The stored form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::RewindMarker => "rewind_marker",
        }
    }
}

impl FromStr for ChatTurnKind {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::Prompt, Self::RewindMarker]
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| ChatParseError {
                what: "turn kind",
                value: s.to_owned(),
            })
    }
}

/// One prompt and its run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurn {
    pub id: ChatTurnId,
    pub chat_id: ChatId,
    /// 1, 2, 3 ... within the chat.
    pub seq: i64,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: ChatAccess,
    pub targets: Vec<CheckoutId>,
    pub status: TurnStatus,
    /// The `chat_turn` job; none while the turn waits in the queue.
    pub job_id: Option<JobId>,
    /// How it ended, when that is worth saying (a failure's cause).
    pub outcome: Option<String>,
    pub cost_usd: Option<f64>,
    pub created_at: UnixMillis,
    pub started_at: Option<UnixMillis>,
    pub finished_at: Option<UnixMillis>,
    /// Set by `chat.cancel` on a running turn: the runner sees it, kills the agent and settles
    /// the turn `CANCELLED`. The first request's time is kept.
    pub cancel_requested_at: Option<UnixMillis>,
    /// The account the turn was billed to, resolved when it started; none while queued, and when
    /// the agent's login could not be told.
    #[serde(default)]
    pub agent_account: Option<AgentAccountRecord>,
    /// The plan (and task) the turn was sent about; none for an ordinary turn.
    #[serde(default)]
    pub subject: Option<ChatSubject>,
    /// A user's turn, or the marker a rewind added.
    #[serde(default)]
    pub kind: ChatTurnKind,
    /// The prompt is not one the user wrote: otd or an agent sent it (a compaction, a delegated or
    /// automation run, an agent's `chat.send`). Recalling sent prompts skips it (plan 01a29437).
    #[serde(default)]
    pub app_sent: bool,
    /// Which turn of the thread's goal this is (`/goal`, plan 01a29437): its prompt is the goal's,
    /// not typed by the user. None for every other turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_step: Option<u32>,
    /// The queued message is being handed to the running turn (`chat.steer`): it leaves the queue
    /// once the agent has it, and goes back to waiting if the turn ends first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steering: bool,
    /// The images sent with the turn (plan b8f7f54e), in the order they were sent.
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// A turn to append. `enqueue` also writes its `chat_turn` job, in the same transaction; leave it
/// false for a follow-up that waits behind a running turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewChatTurn {
    pub chat_id: ChatId,
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub access: ChatAccess,
    #[serde(default)]
    pub targets: Vec<CheckoutId>,
    #[serde(default)]
    pub enqueue: bool,
    #[serde(default)]
    pub subject: Option<ChatSubject>,
    /// Uploaded images the turn sends (plan b8f7f54e); each is marked sent by this turn in the
    /// same transaction. One already sent by another turn is refused.
    #[serde(default)]
    pub attachments: Vec<AttachmentId>,
}

/// A change to a queued turn; absent fields stay as they are. `model` and `effort` replace the
/// stored value, so `Some(None)` clears one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnEdit {
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub model: Option<Option<String>>,
    #[serde(default)]
    pub effort: Option<Option<String>>,
    #[serde(default)]
    pub access: Option<ChatAccess>,
    #[serde(default)]
    pub targets: Option<Vec<CheckoutId>>,
}

/// One row of a chat's history. `id` is the subscription cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatEvent {
    pub id: i64,
    pub chat_id: ChatId,
    /// None for events about the chat itself.
    pub turn_id: Option<ChatTurnId>,
    /// `text`, `toolCall`, `turnStarted`, `queueChanged` ...; the runner and API own the names.
    pub kind: String,
    pub payload: serde_json::Value,
    pub at: UnixMillis,
}

/// How an agent run ended, as a chat event carries it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatRunOutcome {
    Success,
    /// The CLI reported an error; `message` is for people.
    Error {
        message: String,
    },
    /// A subscription usage limit stopped the run. `resets_at` is Unix seconds.
    UsageLimited {
        window: Option<String>,
        resets_at: Option<i64>,
    },
    /// The conversation no longer fits the model's context window.
    ContextOverflow {
        message: String,
    },
}

/// What the user picks on a permission prompt (`chat.permission.respond`'s `decision`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionChoice {
    Allow,
    /// Allow this one, and every later request of the thread that the rule formed from it covers
    /// ([`crate::RuleSpec`]). Refused when no safe rule can be formed.
    AlwaysAllow,
    Deny,
    /// Allow this one, save the thread rule as [`Self::AlwaysAllow`] does, and add the picked
    /// scope as an entry to the `allowedCommands` of the automation that started the turn, so every
    /// later run of it is allowed the command too (plan 01a2804e, decisions Q4 to Q7). Only a shell
    /// command, only on a turn an automation started; refused otherwise, with nothing answered.
    // Its name before automations had theirs (plan 73054dd5), which older peers still send.
    #[serde(rename = "allowOnSchedule", alias = "allowOnAutomation")]
    AllowOnAutomation,
    /// Allow this one, and every later request of any thread of the request's repository that the
    /// rule formed from it covers ([`crate::RepositoryScopes`], plan 01a29438). Refused when no
    /// safe rule can be formed or the repository cannot be told, with nothing answered.
    AlwaysAllowInRepository,
}

/// How a permission request was answered, as stored and as the resolving event carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "behavior",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PermissionAnswer {
    /// Run the call with the input the agent asked with.
    Allow,
    /// Refuse the call; `message` is what the agent is told (the runner supplies its default when
    /// absent).
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

impl PermissionAnswer {
    /// The answer for a user's `choice`, a blank `message` counting as none.
    #[must_use]
    pub fn from_choice(choice: PermissionChoice, message: Option<String>) -> Self {
        match choice {
            PermissionChoice::Allow
            | PermissionChoice::AlwaysAllow
            | PermissionChoice::AllowOnAutomation
            | PermissionChoice::AlwaysAllowInRepository => Self::Allow,
            PermissionChoice::Deny => Self::Deny {
                message: message.filter(|m| !m.trim().is_empty()),
            },
        }
    }

    /// `allow` or `deny`: the stored `decision` column.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny { .. } => "deny",
        }
    }
}

/// Who or what settled a permission request (plan decision 6).
///
/// `Interrupted` is the "unanswered" outcome: the daemon restarted or the turn's lease was lost
/// while the request was pending, so nobody decided. It is recorded as a deny (with no message)
/// so a resolved request always has an answer, and `by` is what tells it from a user's deny.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionResolvedBy {
    User,
    /// The turn was cancelled while the request was pending.
    Cancel,
    Interrupted,
    /// An "always allow in this thread" rule covered it: nobody was asked.
    Rule,
    /// The allowed commands of the automation that started the turn covered it: nobody was asked
    /// (plan 01a2804e, decision Q9). Only a shell command of a turn the automation started.
    /// Stored and sent as `schedule`, its name before plan 73054dd5.
    #[serde(rename = "schedule")]
    Automation,
    /// An "always allow in this repository" rule covered it: nobody was asked (plan 01a29438).
    RepositoryRule,
    /// Nobody answered it in time in a turn an automation started, so otd refused it.
    Unanswered,
}

impl PermissionResolvedBy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Cancel => "cancel",
            Self::Interrupted => "interrupted",
            Self::Rule => "rule",
            Self::Automation => "schedule",
            Self::RepositoryRule => "repositoryRule",
            Self::Unanswered => "unanswered",
        }
    }
}

impl FromStr for PermissionResolvedBy {
    type Err = ChatParseError;

    fn from_str(s: &str) -> Result<Self, ChatParseError> {
        match s {
            "user" => Ok(Self::User),
            "cancel" => Ok(Self::Cancel),
            "interrupted" => Ok(Self::Interrupted),
            "rule" => Ok(Self::Rule),
            "schedule" => Ok(Self::Automation),
            "repositoryRule" => Ok(Self::RepositoryRule),
            "unanswered" => Ok(Self::Unanswered),
            _ => Err(ChatParseError {
                what: "permission resolver",
                value: s.to_owned(),
            }),
        }
    }
}

/// The tool name Claude Code asks clarifying questions with. A request for it is a
/// [`ChatAgentEvent::QuestionAsked`], never a tool-permission prompt.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

/// One choice offered with a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A clarifying question the agent asks the user mid-turn. The agent waits for the answer; no
/// access mode answers it for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// The question itself, also the key its answer is filed under.
    pub question: String,
    /// A short label for it (a chip), when the agent gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// The choices offered; the user may also answer in their own words.
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    /// Several options may be picked.
    #[serde(default)]
    pub multi_select: bool,
}

/// The user's answers to a turn's questions: each question's text to its answer, the picked
/// labels joined with `", "` or the user's own words.
pub type QuestionAnswers = BTreeMap<String, String>;

/// The uploaded files to attach to an answer: a question's text to their ids, in order.
pub type QuestionAttachments = BTreeMap<String, Vec<AttachmentId>>;

/// The files an answer carried: a question's text to them, in order.
pub type QuestionFiles = BTreeMap<String, Vec<Attachment>>;

/// A tool-permission request of a turn, as stored: pending until `answer` is set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub turn_id: ChatTurnId,
    pub request_id: String,
    pub tool: String,
    pub input: serde_json::Value,
    pub description: Option<String>,
    pub blocked_path: Option<String>,
    pub requested_at: UnixMillis,
    /// None while pending.
    pub answer: Option<PermissionAnswer>,
    pub decided_by: Option<PermissionResolvedBy>,
    pub decided_at: Option<UnixMillis>,
    /// Set when the request is a clarifying question rather than a tool prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<Question>>,
    /// A question's answers, once the user gave them (an `Allow` answer). A declined,
    /// cancelled or interrupted question is a `Deny` with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<QuestionAnswers>,
    /// The files attached to the answers, when any were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<QuestionFiles>,
    /// Set when the agent asks for a secret rather than to use a tool (plan 01a2c5bb). Never
    /// holds the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<SecretAsk>,
    /// The private file a given secret went to, when it went to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_file_id: Option<ChatSecretId>,
}

impl PermissionRequest {
    /// Whether this request is a clarifying question.
    #[must_use]
    pub const fn is_question(&self) -> bool {
        self.questions.is_some()
    }

    /// Whether this request is for a secret.
    #[must_use]
    pub const fn is_secret(&self) -> bool {
        self.secret.is_some()
    }

    /// Whether the agent asks to use a tool: what an allow, a deny or a rule answers.
    #[must_use]
    pub const fn is_tool_prompt(&self) -> bool {
        !self.is_question() && !self.is_secret()
    }

    /// What it asks for, on one line of at most 100 characters: the command, else the
    /// tool and what it acts on, or the question.
    #[must_use]
    pub fn asked_for(&self) -> String {
        if let Some(secret) = &self.secret {
            return clip_line(&format!("secret: {}", secret.name));
        }
        if let Some(question) = self.first_question() {
            return clip_line(&format!("question: {question}"));
        }
        if let Some(command) = self.command() {
            return clip_line(command);
        }
        let target = ChatActivity::approval(
            &self.tool,
            &self.input,
            self.description.as_deref(),
            self.blocked_path.as_deref(),
        )
        .text;
        clip_line(&format!("{} {target}", self.tool))
    }

    /// What a run that is stuck on it waits for: "waiting for permission to run `git fetch`".
    #[must_use]
    pub fn waiting_for(&self) -> String {
        if let Some(secret) = &self.secret {
            return format!("waiting for the secret `{}`", clip_line(&secret.name));
        }
        if let Some(question) = self.first_question() {
            return format!("waiting for an answer to `{}`", clip_line(question));
        }
        let asked = self.asked_for();
        if self.command().is_some() {
            format!("waiting for permission to run `{asked}`")
        } else {
            format!("waiting for permission to use `{asked}`")
        }
    }

    /// The question it asks, the first of several.
    fn first_question(&self) -> Option<&str> {
        let questions = self.questions.as_ref()?;
        questions.first().map(|q| q.question.as_str())
    }

    /// The shell command it asks to run, when it is for one.
    fn command(&self) -> Option<&str> {
        self.input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .filter(|command| !command.trim().is_empty())
    }
}

/// The longest [`PermissionRequest::asked_for`] runs, in characters.
const ASKED_FOR_MAX: usize = 100;

/// `text` with every run of whitespace as one space, cut to [`ASKED_FOR_MAX`] characters.
fn clip_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= ASKED_FOR_MAX {
        return line;
    }
    let cut: String = line.chars().take(ASKED_FOR_MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

/// One complete agent event as stored in `chat_events.payload` (ADR-24). The row's `kind` column
/// holds [`ChatAgentEvent::kind`], and the payload is this value as JSON: an object tagged by
/// `kind` too, with camelCase fields, so a client can decode a payload without the row.
///
/// | kind | fields |
/// | --- | --- |
/// | `text` | `text` (supersedes the live deltas before it) |
/// | `thinking` | `text` |
/// | `toolCall` | `id`, `name`, `input` (JSON) |
/// | `toolResult` | `id`, `output`, `isError` |
/// | `permissionDenied` | `tool`, `message` |
/// | `warning` | `message`, `unapprovedCreate?` (the repository whose worktree create command or setup list was not approved) |
/// | `permissionRequested` | `requestId`, `tool`, `input` (JSON), `description?`, `blockedPath?` |
/// | `permissionResolved` | `requestId`, `decision` (`{behavior: allow}` or `{behavior: deny, message?}`), `by` (`user`, `cancel` or `interrupted`) |
/// | `questionAsked` | `requestId`, `questions` (`[{question, header?, options: [{label, description?}], multiSelect}]`) |
/// | `questionAnswered` | `requestId`, `answers?` (question text to answer; absent when declined or unanswered), `files?` (question text to the attached files), `by` |
/// | `secretRequested` | `requestId`, `name`, `reason`, `destination` (`{kind: file}` or `{kind: mcpServer, serverId, server, field}`) |
/// | `secretResolved` | `requestId`, `outcome` (`{status: saved, fileId?}`, `{status: declined, note?}` or `{status: canceled}`), `by` |
/// | `sessionStarted` | `sessionId`, `model?` |
/// | `compacted` | `summary?`, `preTokens?`, `postTokens?` (the CLI compacted natively) |
/// | `finished` | `outcome` (`{status: success}`, `{status: error, message}` or `{status: usageLimited, window?, resetsAt?}`), `result?`, `costUsd?`, `turns?`, `usage?`, `lastCallUsage?` (`{input, output, cacheRead, cacheCreation}`), `contextWindow?` |
///
/// Text deltas are never stored; `turnAdded`, `turnUpdated` and `turnRemoved` are the API's and
/// the runner's turn changes, not agent events.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatAgentEvent {
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    PermissionDenied {
        tool: String,
        message: String,
    },
    /// A message the user sent into the running turn (`chat.steer`), where the agent took it.
    Steered {
        /// The id the message had in the queue.
        message_id: ChatTurnId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    /// Something the user should know that the agent did not say: an MCP server left out of the
    /// turn because it could not be set up (OT plan c95247a4). The turn went on.
    Warning {
        message: String,
        /// Set when the warning is that this repository's own worktree `create` command or
        /// `setup` list is not approved, so it was not run (OT plan a2a61f62): a client offers to
        /// review it, with no need to read `message`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unapproved_create: Option<RepositoryId>,
    },
    /// The enabled MCP servers left out of the turn, each with why: every one, as the run had
    /// them. A client groups them by reason and shows the notice on a thread's first turn, and
    /// later only when the set changes. The turn went on.
    McpSkipped {
        servers: Vec<crate::McpSkipped>,
        /// The repository whose Agent setup holds the servers, when the turn has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repository_id: Option<RepositoryId>,
    },
    /// The agent paused the turn to ask before using `tool`. It stays pending until a
    /// [`ChatAgentEvent::PermissionResolved`] with the same `request_id` follows.
    PermissionRequested {
        request_id: String,
        tool: String,
        input: serde_json::Value,
        /// The agent's own one-line account of what the call does, for the prompt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// The path outside the working directories the call needs, when that is why it asks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocked_path: Option<String>,
    },
    /// A pending permission request was settled; see [`PermissionAnswer`] and
    /// [`PermissionResolvedBy`].
    PermissionResolved {
        request_id: String,
        decision: PermissionAnswer,
        by: PermissionResolvedBy,
    },
    /// The agent paused the turn to ask the user `questions`. It stays open until a
    /// [`ChatAgentEvent::QuestionAnswered`] with the same `request_id` follows.
    QuestionAsked {
        request_id: String,
        questions: Vec<Question>,
    },
    /// An open question was settled: answered by the user (`answers` set), declined by them, or
    /// left unanswered by a cancel or an interruption (`by`).
    QuestionAnswered {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<QuestionAnswers>,
        /// The files attached to the answers, when any were.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files: Option<QuestionFiles>,
        by: PermissionResolvedBy,
    },
    /// The agent asked the user for a secret (plan 01a2c5bb). It stays open until a
    /// [`ChatAgentEvent::SecretResolved`] with the same `request_id` follows.
    SecretRequested {
        request_id: String,
        #[serde(flatten)]
        ask: SecretAsk,
    },
    /// An open secret request ended. Never holds the value.
    SecretResolved {
        request_id: String,
        outcome: SecretOutcome,
        by: PermissionResolvedBy,
    },
    SessionStarted {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// The CLI compacted the session itself (`/compact`); it goes on from `summary`.
    Compacted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        post_tokens: Option<u64>,
    },
    Finished {
        outcome: ChatRunOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turns: Option<u32>,
        /// Tokens summed over every call in the turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TokenUsage>,
        /// The usage of the turn's last model call; its prompt size is the context used.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_call_usage: Option<TokenUsage>,
        /// The context window the CLI reported for the turn's model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_window: Option<u64>,
    },
}

impl ChatAgentEvent {
    /// The `chat_events.kind` this event is stored under.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Thinking { .. } => "thinking",
            Self::ToolCall { .. } => "toolCall",
            Self::ToolResult { .. } => "toolResult",
            Self::PermissionDenied { .. } => "permissionDenied",
            Self::Steered { .. } => "steered",
            Self::Warning { .. } => "warning",
            Self::McpSkipped { .. } => "mcpSkipped",
            Self::PermissionRequested { .. } => "permissionRequested",
            Self::PermissionResolved { .. } => "permissionResolved",
            Self::QuestionAsked { .. } => "questionAsked",
            Self::QuestionAnswered { .. } => "questionAnswered",
            Self::SecretRequested { .. } => "secretRequested",
            Self::SecretResolved { .. } => "secretResolved",
            Self::SessionStarted { .. } => "sessionStarted",
            Self::Compacted { .. } => "compacted",
            Self::Finished { .. } => "finished",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_says_in_a_line_what_it_asks_for() {
        let request = |tool: &str, input: serde_json::Value| PermissionRequest {
            turn_id: ChatTurnId::new_v7(),
            request_id: "r".to_owned(),
            tool: tool.to_owned(),
            input,
            description: None,
            blocked_path: None,
            requested_at: UnixMillis(0),
            answer: None,
            decided_by: None,
            decided_at: None,
            questions: None,
            answers: None,
            files: None,
            secret: None,
            secret_file_id: None,
        };
        let shell = request(
            "Bash",
            serde_json::json!({ "command": "git fetch \\\n  origin" }),
        );
        assert_eq!(shell.asked_for(), "git fetch \\ origin");
        assert_eq!(
            shell.waiting_for(),
            "waiting for permission to run `git fetch \\ origin`"
        );
        let write = request(
            "Write",
            serde_json::json!({ "file_path": "a.rs", "content": "x" }),
        );
        assert_eq!(
            write.waiting_for(),
            "waiting for permission to use `Write a.rs`"
        );
        assert_eq!(request("Odd", serde_json::json!({})).asked_for(), "Odd");
        let mut question = request(QUESTION_TOOL, serde_json::json!({}));
        question.questions = Some(vec![Question {
            question: "Which branch?".to_owned(),
            header: None,
            options: Vec::new(),
            multi_select: false,
        }]);
        assert_eq!(question.asked_for(), "question: Which branch?");
        assert_eq!(
            question.waiting_for(),
            "waiting for an answer to `Which branch?`"
        );
        assert!(shell.is_tool_prompt() && !question.is_tool_prompt());
        let mut secret = request(crate::SECRET_TOOL, serde_json::json!({}));
        secret.secret = Some(SecretAsk {
            name: "STRIPE_KEY".to_owned(),
            reason: "to test a charge".to_owned(),
            destination: crate::SecretDestination::File,
        });
        assert_eq!(secret.asked_for(), "secret: STRIPE_KEY");
        assert_eq!(secret.waiting_for(), "waiting for the secret `STRIPE_KEY`");
        assert!(!secret.is_tool_prompt());
    }

    #[test]
    fn a_new_threads_default_is_the_lowest_of_its_repositories() {
        let (a, b) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        let mut defaults = AccessDefaults::default();
        assert_eq!(defaults.resolve(&[a]), None);
        defaults.repositories = vec![RepositoryAccessDefault {
            repository_id: a,
            access: Some(ChatAccess::FullAccess),
            from_project: false,
        }];
        let own = Some((ChatAccess::FullAccess, AccessDefaultSource::Repository));
        assert_eq!(defaults.resolve(&[a]), own);
        assert_eq!(defaults.resolve(&[a, b]), own);
        assert_eq!(defaults.resolve(&[]), None);
        defaults.global = Some(ChatAccess::Supervised);
        let global = Some((ChatAccess::Supervised, AccessDefaultSource::Global));
        assert_eq!(defaults.resolve(&[a]), own);
        assert_eq!(defaults.resolve(&[a, b]), global);
        assert_eq!(defaults.resolve(&[]), global);
        defaults.repositories[0].from_project = true;
        let project = Some((ChatAccess::FullAccess, AccessDefaultSource::Project));
        assert_eq!(defaults.resolve(&[a]), project);
        defaults.repositories[0].access = None;
        assert_eq!(defaults.resolve(&[a]), None);
    }

    #[test]
    fn a_mode_is_capped_at_its_ceiling() {
        use ChatAccess::{Auto, AutoAcceptEdits, FullAccess, Supervised};
        assert_eq!(FullAccess.capped_at(Auto), Auto);
        assert_eq!(Auto.capped_at(AutoAcceptEdits), AutoAcceptEdits);
        assert!(Auto.exceeds(AutoAcceptEdits) && FullAccess.exceeds(Auto) && !Auto.exceeds(Auto));
        assert_eq!("auto".parse::<ChatAccess>().ok(), Some(Auto));
        assert_eq!(FullAccess.capped_at(Supervised), Supervised);
        assert_eq!(Supervised.capped_at(FullAccess), Supervised);
        assert_eq!(FullAccess.capped_at(AutoAcceptEdits), AutoAcceptEdits);
        assert!(AutoAcceptEdits.exceeds(Supervised) && !Supervised.exceeds(Supervised));
    }

    #[test]
    fn a_child_state_is_what_it_waits_on_else_how_its_latest_turn_ended() {
        use ChatAttention as A;
        assert_eq!(
            ChildState::derive(A::NeedsApproval, Some(TurnStatus::Running)),
            ChildState::Waiting
        );
        assert_eq!(
            ChildState::derive(A::Working, Some(TurnStatus::Queued)),
            ChildState::Running
        );
        assert_eq!(ChildState::derive(A::Idle, None), ChildState::Idle);
        assert_eq!(
            ChildState::derive(A::Idle, Some(TurnStatus::Completed)),
            ChildState::Completed
        );
        assert_eq!(
            ChildState::derive(A::Idle, Some(TurnStatus::Interrupted)),
            ChildState::Failed
        );
        assert_eq!(
            ChildState::derive(A::Idle, Some(TurnStatus::Cancelled)),
            ChildState::Cancelled
        );
        assert!(ChildState::Waiting.is_active() && !ChildState::Completed.is_active());
    }

    #[test]
    fn a_chat_without_pull_requests_reads_back_with_none() -> serde_json::Result<()> {
        let chat: Chat = serde_json::from_value(serde_json::json!({
            "id": "01a23586-0000-7000-8000-000000000001",
            "title": "old",
            "titleSetByUser": false,
            "pinned": false,
            "driver": "claude",
            "model": null,
            "effort": null,
            "access": "supervised",
            "targets": [],
            "resumeSessionId": null,
            "deletedAt": null,
            "createdAt": 1,
            "updatedAt": 1
        }))?;
        assert!(chat.pull_requests.is_empty());
        assert_eq!(chat.group_id, None);
        Ok(())
    }

    #[test]
    fn access_and_status_round_trip() -> Result<(), ChatParseError> {
        for access in ChatAccess::ALL {
            assert_eq!(access.as_str().parse::<ChatAccess>()?, access);
        }
        for status in TurnStatus::ALL {
            assert_eq!(status.as_str().parse::<TurnStatus>()?, status);
        }
        assert!("root".parse::<ChatAccess>().is_err());
        Ok(())
    }

    #[test]
    fn serde_forms_match_the_stored_forms() -> Result<(), serde_json::Error> {
        for access in ChatAccess::ALL {
            assert_eq!(
                serde_json::to_string(&access)?,
                format!("\"{}\"", access.as_str())
            );
        }
        for status in TurnStatus::ALL {
            assert_eq!(
                serde_json::to_string(&status)?,
                format!("\"{}\"", status.as_str())
            );
        }
        Ok(())
    }

    #[test]
    fn titles_are_cut_at_a_word_boundary() {
        assert_eq!(derive_title("  fix   the\n build  "), "fix the build");
        assert_eq!(derive_title(" \n "), "");
        let long = "word ".repeat(40);
        let title = derive_title(&long);
        assert!(title.chars().count() <= DERIVED_TITLE_MAX);
        assert!(title.ends_with("word") && title.len() > 70, "{title:?}");
        let one = "x".repeat(200);
        assert_eq!(derive_title(&one).chars().count(), DERIVED_TITLE_MAX);
    }

    #[test]
    fn agent_events_have_a_stable_wire_shape() -> Result<(), serde_json::Error> {
        let event = ChatAgentEvent::ToolResult {
            id: "t1".to_owned(),
            output: "ok".to_owned(),
            is_error: false,
        };
        let json = serde_json::to_value(&event)?;
        assert_eq!(
            json,
            serde_json::json!({"kind": "toolResult", "id": "t1", "output": "ok", "isError": false})
        );
        assert_eq!(json["kind"], event.kind());
        let finished = ChatAgentEvent::Finished {
            outcome: ChatRunOutcome::Error {
                message: "boom".to_owned(),
            },
            result: None,
            cost_usd: Some(0.5),
            turns: None,
            usage: None,
            last_call_usage: None,
            context_window: None,
        };
        let json = serde_json::to_value(&finished)?;
        assert_eq!(
            json,
            serde_json::json!({"kind": "finished", "outcome": {"status": "error", "message": "boom"}, "costUsd": 0.5})
        );
        assert_eq!(serde_json::from_value::<ChatAgentEvent>(json)?, finished);
        Ok(())
    }

    #[test]
    fn permission_events_have_a_stable_wire_shape() -> Result<(), serde_json::Error> {
        let asked = ChatAgentEvent::PermissionRequested {
            request_id: "r1".to_owned(),
            tool: "Bash".to_owned(),
            input: serde_json::json!({"command": "ls"}),
            description: None,
            blocked_path: Some("/etc".to_owned()),
        };
        let json = serde_json::to_value(&asked)?;
        assert_eq!(
            json,
            serde_json::json!({"kind": "permissionRequested", "requestId": "r1", "tool": "Bash",
                "input": {"command": "ls"}, "blockedPath": "/etc"})
        );
        assert_eq!(json["kind"], asked.kind());
        assert_eq!(serde_json::from_value::<ChatAgentEvent>(json)?, asked);
        let resolved = ChatAgentEvent::PermissionResolved {
            request_id: "r1".to_owned(),
            decision: PermissionAnswer::Deny { message: None },
            by: PermissionResolvedBy::Interrupted,
        };
        let json = serde_json::to_value(&resolved)?;
        assert_eq!(
            json,
            serde_json::json!({"kind": "permissionResolved", "requestId": "r1",
                "decision": {"behavior": "deny"}, "by": "interrupted"})
        );
        assert_eq!(json["kind"], resolved.kind());
        assert_eq!(serde_json::from_value::<ChatAgentEvent>(json)?, resolved);
        Ok(())
    }

    #[test]
    fn a_blank_deny_message_is_no_message() {
        assert_eq!(
            PermissionAnswer::from_choice(PermissionChoice::Deny, Some("  ".to_owned())),
            PermissionAnswer::Deny { message: None }
        );
        assert_eq!(
            PermissionAnswer::from_choice(PermissionChoice::Allow, Some("x".to_owned())),
            PermissionAnswer::Allow
        );
    }

    #[test]
    fn only_queued_and_running_are_open() {
        let open: Vec<_> = TurnStatus::ALL
            .into_iter()
            .filter(|status| !status.is_settled())
            .collect();
        assert_eq!(open, [TurnStatus::Queued, TurnStatus::Running]);
    }
}
