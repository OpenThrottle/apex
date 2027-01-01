//! Wire types of the `chat.*` methods (ADR-24).

use ot_domain::{
    AgentSession, AutomationId, AutomationRunId, BrowserProfileId, Chat, ChatAccess, ChatEvent,
    ChatGoal, ChatId, ChatRule, ChatSecretFile, ChatSubject, ChatTurn, ChatTurnId, CheckoutId,
    CheckoutKind, GoalRequest, PlanId, PreparedWorktreeId, RepositoryId, RuleSpec, TokenUsage,
    UnixMillis,
};
use serde::{Deserialize, Serialize};

/// How many chats `chat.list` returns when the caller names no limit.
pub const CHAT_PAGE_DEFAULT: u32 = 50;
/// The most chats one `chat.list` call returns.
pub const CHAT_PAGE_MAX: u32 = 200;
/// How many turns `chat.turns` returns when the caller names no limit.
pub const CHAT_TURNS_DEFAULT: u32 = 20;
/// The most turns one `chat.turns` call returns.
pub const CHAT_TURNS_MAX: u32 = 100;

/// The most prompts `composer.prompts.recent` returns.
pub const RECENT_PROMPTS: u32 = 100;

/// The page size `chat.list` uses for a requested `limit`.
#[must_use]
pub fn chat_page_limit(limit: Option<u32>) -> u32 {
    limit.map_or(CHAT_PAGE_DEFAULT, |limit| limit.clamp(1, CHAT_PAGE_MAX))
}

/// The page size `chat.turns` uses for a requested `limit`.
#[must_use]
pub fn chat_turns_limit(limit: Option<u32>) -> u32 {
    limit.map_or(CHAT_TURNS_DEFAULT, |limit| limit.clamp(1, CHAT_TURNS_MAX))
}

/// The composer's choices for a turn. Whatever is absent is the chat's last setting, or the
/// driver's default for a new chat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnSettings {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub access: Option<ChatAccess>,
    /// Registered checkout ids, the first being the working directory. Never paths.
    #[serde(default)]
    pub targets: Option<Vec<CheckoutId>>,
    /// Start a new chat in a fresh git worktree of a repository (plan 01a2344c) instead of an
    /// existing checkout: the daemon creates it when the first turn starts and makes it the chat's
    /// working directory. Only on a chat's first turn, and never with `targets`.
    #[serde(default)]
    pub worktree: Option<NewWorktree>,
    /// The plan, and on a task screen the task, this turn is about. The daemon tells the agent
    /// which they are when the turn starts. Per turn, not per chat: the next turn may name another
    /// task. A plan that does not exist is `NOT_FOUND`; a task that is gone by the time the turn
    /// runs is dropped and the agent is told the plan only.
    #[serde(default)]
    pub subject: Option<ChatSubject>,
    /// The plan a new chat belongs to (the plan's chat, see `chat.forPlan`). Only `chat.send`
    /// with no `chatId` reads it: it is ignored when sending to an existing chat, and by
    /// `chat.delegate`. A plan that does not exist is `NOT_FOUND`, before anything is created.
    /// Not the same as `subject`, which is per turn and may be cleared.
    #[serde(default)]
    pub plan_id: Option<PlanId>,
    /// Turn the browser toolset on for a new chat (`chat.setBrowser` does it for an existing one).
    /// Only `chat.send` with no `chatId` reads it. Only the user sets it: an agent's send naming
    /// it is refused.
    #[serde(default)]
    pub browser: Option<bool>,
    /// The browser profile a new chat's browser uses (`chat.setBrowserProfile` picks it for an
    /// existing one); absent, the default profile. Only `chat.send` with no `chatId` reads it,
    /// and only the user sets it. `NOT_FOUND` for a profile that does not exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile_id: Option<BrowserProfileId>,
    /// Let a new chat's agent use devices (`chat.setDevices` does it for an existing one). Only
    /// `chat.send` with no `chatId` reads it, and only the user sets it: an agent's send naming it
    /// is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<bool>,
    /// `/goal`: the prompt becomes the thread's goal, replacing any it has, and this turn is its
    /// first. Only `chat.send` reads it, and only the user sets it: an agent's send naming it is
    /// refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalRequest>,
    /// The command run whose script sends this (`ot` reads it from `OT_COMMAND_RUN_ID`, plan
    /// 735b50a9): the turn's access is held to what the run's automation allows, naming more is
    /// refused, and a new chat, or one that a run started, belongs to the run from now on. Only
    /// `chat.send` reads it, from a local client, while the run is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_run_id: Option<AutomationRunId>,
}

/// A new git worktree to start a chat in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewWorktree {
    pub repository_id: RepositoryId,
    /// The branch or ref to start from; absent is `origin/<default branch>`, fetched first. A
    /// branch of the remote, `origin/<branch>`, is fetched first too.
    #[serde(default)]
    pub base: Option<String>,
    /// The new branch's name, used as it is. Absent is named by the repository's branch naming
    /// setting, else `chat/<first 8 characters of the chat id>` (the branch prefix in place of
    /// `chat/` once one is set). A taken name gets `-2`, `-3`... appended.
    #[serde(default)]
    pub branch: Option<String>,
    /// More repositories that get a worktree on the same branch, in one thread folder (OT plan
    /// a2a61f62, decisions 7 and 8). Each takes its own `base`. A repository that is a submodule
    /// of another in the set is covered by its parent and dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_repositories: Vec<ot_domain::WorktreeRepository>,
    /// What `chat.worktree.prepare` answered for this same worktree. One that is not ready, is
    /// gone or no longer matches is ignored, and the worktree is made as usual.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<PreparedWorktreeId>,
}

/// What `chat.worktree.prepare` answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreePrepared {
    /// Send it as [`NewWorktree::prepared`]. None when nothing is prepared: the setting is off, a
    /// repository has a `create` command of its own, or preparing it failed.
    pub token: Option<PreparedWorktreeId>,
}

/// What "Allow on every run of <automation>" offers on one pending permission request
/// (`chat.permission.automationOffer`, plan 01a2804e): the automation that started the turn and the
/// scopes its driver can add to its `allowedCommands`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationGrantOffer {
    pub automation_id: AutomationId,
    pub automation_name: String,
    /// The automation's agent as the app names it (`Claude Code`), for a widened scope's note.
    pub driver_name: String,
    /// The scopes that can be added, narrowest first, each one of the request's
    /// `RuleSpec::scopes_for_request`. Empty when none can, and `refused` says why.
    pub scopes: Vec<AutomationGrantScope>,
    /// Why no scope can be added (a compound command, a refused entry, a driver that cannot
    /// express it); none while `scopes` has one.
    pub refused: Option<String>,
    /// The automation already allows `max` commands: nothing more can be added until one is removed.
    pub full: bool,
    /// The most allowed commands an automation holds.
    pub max: u32,
}

/// What "Always allow in this repository" offers on a pending permission request
/// (`chat.permission.repositoryOffer`, plan 01a29438): the repository the request is in and the
/// rules otd would save for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryGrantOffer {
    pub repository_id: RepositoryId,
    pub repository_name: String,
    /// The rules that can be saved, narrowest first, never empty. A file's or folder's path is
    /// relative to its checkout.
    pub scopes: Vec<RuleSpec>,
    /// The index in `scopes` of the one saved when none is picked.
    pub default_scope: u32,
}

/// One scope a [`AutomationGrantOffer`] can add.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationGrantScope {
    /// The scope as `chat.permission.respond` takes it in `rule`.
    pub rule: RuleSpec,
    /// The entry it adds, in OT's format: `git diff` or `git diff *`.
    pub entry: String,
    /// What the automation's driver actually allows for it, when wider than `entry` (its CLI's own
    /// allow-list cannot say less): `npm run *` for `npm run build *`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<String>,
}

/// A turn and the events it produced, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnEvents {
    pub turn: ChatTurn,
    pub events: Vec<ChatEvent>,
}

/// A turn that matches a `chat.find` query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFindTurn {
    pub seq: i64,
    /// How many times the query matches in the turn.
    pub matches: u32,
}

/// What `chat.find` returns: the turns of a thread that match, oldest first. No positions: the
/// client works those out in the turns it has loaded, with `ot_domain::find_in_text`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFindResult {
    pub turns: Vec<ChatFindTurn>,
    /// The sum of the turns' matches.
    pub total: u32,
}

/// What `chat.turns` returns: a window of a chat's turns, for the thread and "load earlier".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnsPage {
    /// The turns of this window in order, oldest first.
    pub turns: Vec<ChatTurnEvents>,
    /// Pass as `before` to load the turns before this window; `None` when this window starts at
    /// the chat's first turn.
    pub earlier: Option<i64>,
    /// The chat's latest event id as of before the turns were read: subscribe with it as `since`
    /// and merge by event id, so nothing falls between the load and the stream.
    pub last_event_id: i64,
    /// Every agent session of the chat, oldest first, whatever the window: a client draws a divider
    /// before the first turn of each session after the first (its `afterTurnSeq` + 1). Sessions
    /// begun later arrive as `agentSessionStarted` events.
    #[serde(default)]
    pub agent_sessions: Vec<AgentSession>,
    /// How many turns an edit hid that `chat.undoEdit` can still bring back.
    #[serde(default)]
    pub undo_edit: Option<u32>,
    /// The thread's goal. Later changes arrive as `goalChanged` events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<ChatGoal>,
}

/// What `chat.clear`, `chat.compact` and `chat.restart` return: the session that ended and the one
/// that began. The same pair reaches subscribers as an `agentSessionStarted` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionChange {
    pub ended: AgentSession,
    pub started: AgentSession,
}

/// What `chat.app.resolve` returns (plan 01a2344c): the MCP App a tool call shows, to render below
/// the call in the sandboxed surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAppResource {
    /// The MCP server, as the agent named it (`mcp__<server>__<tool>`).
    pub server: String,
    /// The tool the agent called.
    pub tool: String,
    /// The app's `ui://` resource.
    pub uri: String,
    /// The app's HTML.
    pub html: String,
    /// The resource's `_meta.ui` (its CSP wishes, `prefersBorder`), as the server sent it; null
    /// when it sent none.
    #[serde(default)]
    pub meta: serde_json::Value,
    /// The server's tools that say they change nothing (`readOnlyHint`): an app may call these
    /// without asking the user.
    #[serde(default)]
    pub read_only_tools: Vec<String>,
}

/// One tool call `chat.app.resolveMany` asks about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAppCall {
    pub turn_id: ChatTurnId,
    pub call_id: String,
}

/// One answer of `chat.app.resolveMany`, in the order the calls were asked: the call's app,
/// neither (its tool has none), or why it could not be resolved, as `chat.app.resolve` would have
/// failed for it alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAppResolution {
    pub call_id: String,
    #[serde(default)]
    pub app: Option<ChatAppResource>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Where a delegated child works (plan 01a2344c).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DelegateTarget {
    /// The parent's own checkouts, its working directory first.
    #[default]
    SameCheckout,
    /// A fresh git worktree of the repository of the parent's working directory.
    NewWorktree {
        /// The branch or ref to start from; absent is `origin/<default branch>`.
        #[serde(default)]
        base: Option<String>,
        /// The new branch; absent is named as [`NewWorktree::branch`] is.
        #[serde(default)]
        branch: Option<String>,
    },
    /// A machine linked by pairing, by the name of its credentials file. The daemons do not talk
    /// to each other: `chat.delegate` refuses it, and the `delegate_chat` tool reaches the machine
    /// itself, starting the child there with `chat.send` (plan 01a2344c).
    Machine { machine: String },
}

/// The event kind a parent's transcript gets when its agent delegates a child; its payload is a
/// [`ChildStarted`].
pub const CHILD_STARTED_EVENT: &str = "childStarted";

/// The payload of a parent's `childStarted` event: what the transcript's child card shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildStarted {
    pub child_chat_id: ChatId,
    pub title: String,
    pub driver: String,
    #[serde(default)]
    pub model: Option<String>,
    pub target: DelegateTarget,
}

/// What `chat.send` returns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSent {
    /// The chat, created by this call when none was named.
    pub chat: Chat,
    /// The turn that was added.
    pub turn: ChatTurn,
    /// True when the turn waits in the queue behind a running one; false when it runs now.
    pub queued: bool,
}

/// One message of `chat.subscribe`.
// A `ChatSession` is sent a few times per turn, never held in bulk: boxing it would ripple
// through every client for no gain.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatStreamEvent {
    /// A stored event. Its `id` is the cursor: pass the last one seen as `since` to resume.
    Event { event: ChatEvent },
    /// A piece of the running turn's text, to append. Not stored; the turn's complete `text`
    /// event follows and supersedes it.
    Delta {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        text: String,
    },
    /// The running turn's text so far, to show in place of any partial text held for that turn.
    /// Sent once after the replay when joining mid-turn, and again after a lag.
    Snapshot {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        text: String,
    },
    /// The latest lines a running tool call has printed, to show in place of any held for that
    /// call. Not stored; the call's `toolResult` event supersedes them. Sent a few times a
    /// second at most, and once per running call when joining mid-turn or after a lag. Only for
    /// agents whose CLI streams a command's output.
    ToolOutput {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
        output: String,
    },
    /// The chat's session changed (OT plan 180bae08): a turn started or ended, a tool call came or
    /// went, usage arrived, the queue changed, or the settings or targets did. Derived from the
    /// store, never stored; it carries the whole new value, and is only sent when it differs from
    /// the last one this subscriber got.
    SessionChanged { session: ChatSession },
}

/// What the session drawer shows for a chat (OT plan 180bae08), computed by the daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    pub chat_id: ChatId,
    /// The chat's targets in order; the first is the working directory. A target whose checkout
    /// was deregistered is left out.
    pub targets: Vec<SessionTarget>,
    /// What the next turn will run with.
    pub settings: SessionSettings,
    /// None when neither a context window nor any usage is known.
    pub context: Option<SessionContext>,
    pub cost: SessionCost,
    pub activity: SessionActivity,
    /// What the user chose to always allow in this chat ("Allowed in this thread"), oldest first.
    /// A rule applies to this chat only.
    #[serde(default)]
    pub allowed: Vec<ChatRule>,
    /// The secrets that are in a private file for this chat now, oldest first. Never a value.
    #[serde(default)]
    pub secrets: Vec<ChatSecretFile>,
    /// The chat's daemon has `chat.secrets.add`; an older one does not say.
    #[serde(default)]
    pub takes_secrets: bool,
}

/// One checkout a chat works in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTarget {
    pub checkout_id: CheckoutId,
    pub display_name: String,
    pub kind: CheckoutKind,
    pub path: String,
    /// The branch the checkout last reported; none when it has not reported one.
    pub branch: Option<String>,
    /// True for the first target only.
    pub is_working_directory: bool,
}

/// The settings the chat's next turn runs with, with the driver's defaults filled in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSettings {
    pub driver_id: String,
    pub driver_name: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub effort: Option<String>,
    pub access: ChatAccess,
    /// Full access with at least one target that is a primary checkout.
    pub full_access_on_primary: bool,
}

/// How full the model's context is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionContext {
    /// The model's window in tokens: the CLI's report from the last turn that gave one, else the
    /// model's capability. None when neither is known.
    pub window: Option<u64>,
    /// The prompt size of the last model call (`usage.prompt_tokens()`); none until a turn has
    /// finished with that call's usage.
    pub used: Option<u64>,
    /// The last model call's token counts.
    pub usage: Option<TokenUsage>,
}

/// What the chat has cost, in USD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCost {
    /// The latest settled turn's cost.
    pub last_turn_usd: Option<f64>,
    /// The sum over the chat's turns that reported one.
    pub total_usd: Option<f64>,
}

/// A tool call that has started and not yet returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolCall {
    pub id: String,
    pub name: String,
    pub started_at: UnixMillis,
}

/// What the chat is doing now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActivity {
    /// A turn is running.
    pub running: bool,
    /// The running turn's tool calls that have not returned, oldest first.
    pub in_flight: Vec<SessionToolCall>,
    /// Tool calls that returned in the running turn, or in the last one when none runs.
    pub finished_tool_calls: u32,
    /// Turns waiting behind the running one.
    pub queued_turns: u32,
}
