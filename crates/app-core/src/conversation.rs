//! One chat's conversation (ADR-24): the thread of turns folded from the daemon's stored events and
//! live deltas, the run phase, Stop, "load earlier", the queue of follow-ups and Retry.
//!
//! The thread loads with `chat.turns`, then follows `chat.subscribe` from the page's
//! `lastEventId`, merging by event id so nothing falls between the two or shows twice. A text delta
//! appends to the running turn's partial text, a snapshot replaces it, and the stored `text` event
//! supersedes it. Assistant text is parsed with `ot-markdown`, the same typed tree the description
//! screens use.
//!
//! The offline cache (ADR-16) keeps a [`ConversationSnapshot`]: the chat, its loaded turns with
//! their stored events, and the drawer's session. A restored conversation shows stale until the
//! daemon answers its first load, which replaces it.

use ot_client::domain::prompt_length_refusal;
use ot_client::domain::{ChatGoal, GoalAction};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ot_client::domain::{
    AgentAccountRecord, AgentSession, Attachment, AttachmentId, CHILD_REQUEST_EVENT, Chat,
    ChatAgentEvent, ChatChild, ChatEvent, ChatId, ChatIssueLink, ChatListItem, ChatRuleId,
    ChatRunOutcome, ChatSecretId, ChatTurn, ChatTurnId, ChatTurnKind, ChildRequest, ChildState,
    McpSkipped, OutputTail, PermissionAnswer, PermissionChoice, PermissionResolvedBy, Question,
    QuestionAnswers, QuestionAttachments, QuestionFiles, RepositoryId, RuleSpec,
    SUBAGENT_ENDED_EVENT, SUBAGENT_STARTED_EVENT, SecretAsk, SecretOutcome, SubagentEnded,
    SubagentStarted, TurnStatus, Visual, is_visual_tool, mcp_tool_parts, visual_record_ref,
};
use ot_client::{
    AgentSessionChange, AutomationGrantOffer, CHILD_STARTED_EVENT, ChatAppResolution, ChatSent,
    ChatSession, ChatStreamEvent, ChatTurnEvents, ChatTurnsPage, ChildStarted, DelegateTarget,
    PushConfirmation, RepositoryGrantOffer, SecretAnswer, TurnSettings,
};
use ot_markdown::Document;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use self::activity::{
    ActivityCountView, ActivityDetailView, ActivityFailureView, ActivityFilter, ActivityFilterView,
    ActivityGroupView, ActivityKind, ActivityLiveView, ActivityState, ActivityStepView,
    FILTER_MIN_STEPS, StepFileView,
};
pub use self::apps::{AppAskView, AppDecidedView, AppSurfaceView, OpenLinkView};
pub use self::request_card::{
    ALLOW_KEY, ALWAYS_ALLOW_KEY, AUTOMATION_KEY, AlwaysInRepositoryView, AnswerRowView,
    AutomationChoiceView, AutomationScopeView, CardDiffLine, DENY_KEY, PermissionCardView,
    QuestionCardView, REPOSITORY_KEY, RuleScopeView, app_ask_card, asks_to_push, automation_choice,
    automation_default_scope, option_key, permission_card, push_hooks_line, question_card,
    repository_choice, waiting_label, widened_note, with_automation, with_push_hooks,
    with_repository,
};
pub(crate) use self::secret_card::not_sent;
use self::secret_card::{SECRET_OFFLINE, resolved_secret, secret_card};
pub use self::secret_card::{SecretCardOutcome, SecretCardView, secret_file_left};
pub use self::status_strip::{StatusStripView, StripState};
use crate::attach_visual::{self, AttachVisualModel, AttachVisualView};
use crate::catalog::Catalog;
use crate::chat_changes::{self, ChangesView, ChatChangesModel};
use crate::chat_ref::{self, CopyActionView};
use crate::client::{ClientFailure, FailureKind};
use crate::composer::{RecallSource, without_repeats};
use crate::context_chips::ReviewNote;
use crate::continue_on::{self, ContinueOnModel, ContinueOnView, ContinuedBarView};
use crate::rewind::{self, RewindModel, RewindSubject, RewindView};
use crate::step_diff;
use crate::thread_repositories::{self, ThreadRepositories, ThreadRepositoriesView};

mod activity;
mod announce;
mod apps;
mod find;
pub(crate) mod goal;
mod replies;
mod request_card;
mod secret_card;
mod status_strip;
mod visibility;
use self::activity::{OpenState, StepBody, StepSource, TurnActivity};
pub use self::announce::{AnnouncementLevel, JOIN_DELAY};
use self::announce::{Announcer, Phrase};
pub use self::find::{
    FIND_COUNT_CAP, FIND_PAUSE, FindEvent, FindHighlightView, FindLocationView, FindRangeView,
    ThreadFindView,
};
use self::visibility::Hidden;
pub use self::visibility::{ActivityVisibility, HiddenView};
use crate::attachments::{AttachmentKind, ComposerAttachmentView, TurnAttachmentView};
use crate::common::{Clock, OFFLINE_REASON, Tone, clip, when_label};
use crate::composer::ComposerView;
use crate::composer_editor::{PromptSegment, prompt_segments};
use crate::drawer::{self, DrawerView};
use crate::effect::Effect;
use crate::route_toolbar::RouteToolbarView;
use crate::session_commands::{
    SessionActionView, SessionCommand, SessionDividerView, place_dividers,
};
use crate::thread_chrome::{ThreadStatus, ThreadStatusView};
use crate::toasts::Toast;
use crate::tool_name::tool_label;
use crate::usage_limit::{self, UsageLimitAction, UsageLimitView};

/// How long before a stream that ended on its own is followed again.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// How often the session drawer's running times are refreshed while a tool call is in flight.
pub const DRAWER_TICK: Duration = Duration::from_secs(1);

/// The token of a `chat.send` the conversation makes itself (Retry): the composer's start at 1.
pub const RETRY_TOKEN: u64 = 0;
/// The `chat.send` token of a message an MCP App sent as the user (plan 01a2344c).
pub const APP_MESSAGE_TOKEN: u64 = u64::MAX;

/// How many of a conversation's newest turns the offline cache keeps.
pub const CACHED_TURNS: usize = 50;

/// What the offline cache keeps of a conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConversationSnapshot {
    pub chat: Chat,
    /// The newest loaded turns, oldest first, with the stored events folded into each.
    pub turns: Vec<ChatTurnEvents>,
    /// The `seq` to pass as `before` for the turns before these; `None` at the chat's first turn.
    pub earlier: Option<i64>,
    /// The newest event id folded in.
    pub cursor: i64,
    /// The drawer's data as last read.
    pub session: Option<ChatSession>,
    /// The chat's agent sessions, for the dividers.
    #[serde(default)]
    pub agent_sessions: Vec<AgentSession>,
}

/// The longest tool input or output a view carries.
/// One constant with find's (`ot_domain::FIND_TOOL_TEXT_MAX`): what a step's detail shows is what
/// find can match, so the daemon's count and the app's highlights agree.
const TOOL_TEXT_MAX: usize = ot_client::domain::FIND_TOOL_TEXT_MAX;
/// The longest one-line summary of a tool call.
const SUMMARY_MAX: usize = 200;
/// The longest compact JSON a permission prompt falls back to for a tool it has no summary for.
const PERMISSION_JSON_MAX: usize = 120;

/// What the agent is doing now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatPhase {
    /// Loading the thread or establishing the live stream.
    Connecting,
    /// A turn is running and nothing has been written yet (or the agent is thinking).
    Thinking,
    RunningTool,
    /// Assistant text is streaming in.
    Writing,
    Idle,
}

/// What kind of work a tool call is, from its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolCategory {
    Command,
    Edit,
    Read,
    Search,
    Web,
    Other,
}

impl ToolCategory {
    /// The category of the tool named `name` (the agent's own names, e.g. `Bash`, `Edit`).
    #[must_use]
    pub fn of_tool(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "bash" | "bashoutput" | "killshell" | "killbash" | "shell" => Self::Command,
            "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "file_change"
            | "apply_patch"
            | "patch"
            | "editor"
            | "create"
            | "write_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "search_replace" => Self::Edit,
            "read" | "ls" | "notebookread" => Self::Read,
            "grep" | "glob" | "toolsearch" => Self::Search,
            "webfetch" | "websearch" => Self::Web,
            _ => Self::Other,
        }
    }
}

/// What can happen to the conversation.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The conversation came into view: load it.
    Opened,
    /// A sent image asked for with [`Effect::LoadAttachment`] is in the image cache (`loaded`), or
    /// could not be fetched.
    AttachmentLoaded {
        id: AttachmentId,
        loaded: bool,
    },
    /// `visual.get` answered for [`Effect::LoadVisual`]: the kept HTML, or `None` when it could not
    /// be fetched (the call then draws its input).
    VisualLoaded {
        id: String,
        html: Option<String>,
    },
    /// Load the newest turns again and follow from there (after a reconnect).
    Refresh,
    LoadEarlier,
    /// The find bar over the thread (plan 01a29e9f): `Intent::OpenThreadFind` and its siblings.
    Find(FindEvent),
    /// `chat.turns` answered. `generation` and `before` echo [`Effect::LoadConversation`]; `chat`
    /// is the chat's row, read with a first load.
    Loaded {
        generation: u64,
        before: Option<i64>,
        chat: Option<Box<ChatListItem>>,
        page: ChatTurnsPage,
    },
    LoadFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// The live stream is established. `generation` echoes [`Effect::SubscribeChat`].
    StreamStarted {
        generation: u64,
    },
    StreamFailed {
        generation: u64,
        failure: ClientFailure,
    },
    StreamEnded {
        generation: u64,
    },
    Streamed {
        generation: u64,
        item: ChatStreamEvent,
    },
    /// `chat.session` answered. `generation` echoes [`Effect::LoadChatSession`].
    SessionLoaded {
        generation: u64,
        session: ChatSession,
    },
    /// What was waiting to be announced is due ([`Effect::AnnounceChat`]).
    AnnouncementDue {
        generation: u64,
    },
    /// The drawer's refresh timer ([`Effect::TickChat`]) ran out: running times have moved.
    Ticked {
        generation: u64,
    },
    StopTapped,
    /// Allow or deny a pending permission prompt on a running turn. A blank `message` is none, and
    /// is ignored for an allow. `scope` is the index of the "always allow" scope picked on the card
    /// (`PermissionCardView::scopes`); none, or one out of range, is the default rule. For
    /// `AllowOnAutomation` it indexes the automation choice's own scopes (`AutomationChoiceView::scopes`),
    /// and none is its `default_scope`; `AlwaysAllowInRepository` likewise
    /// (`AlwaysInRepositoryView::scopes`).
    PermissionAnswerTapped {
        turn_id: ChatTurnId,
        request_id: String,
        choice: PermissionChoice,
        message: Option<String>,
        scope: Option<usize>,
    },
    /// Give or refuse the secret a running turn waits for. The value goes into the effect and is
    /// kept nowhere else.
    SecretAnswerTapped {
        turn_id: ChatTurnId,
        request_id: String,
        answer: SecretAnswer,
    },
    /// `chat.secrets.answer` failed: the card stays and says `problem`.
    SecretAnswerFailed {
        turn_id: ChatTurnId,
        request_id: String,
        problem: String,
    },
    /// Delete the file of a secret this thread was given.
    SecretRemoveTapped {
        secret_id: ChatSecretId,
    },
    /// `chat.secrets.remove` failed: the file is still there.
    SecretRemoveFailed {
        message: String,
    },
    /// `chat.wakeOnPr` answered for [`Effect::LoadWakeOnPr`].
    WakeOnPrLoaded {
        chat_id: ChatId,
        on: bool,
    },
    /// The "Wake on PR activity" switch.
    WakeOnPrToggled {
        on: bool,
    },
    /// `chat.setWakeOnPr` went through.
    WakeOnPrSaved {
        chat_id: ChatId,
    },
    /// `chat.setWakeOnPr` failed: the switch goes back from `on`.
    WakeOnPrSaveFailed {
        chat_id: ChatId,
        on: bool,
        message: Option<String>,
    },
    /// Revoke the thread's "always allow" rule `rule_id`.
    RevokeRuleTapped {
        rule_id: ChatRuleId,
    },
    /// `chat.permission.respond` failed: the prompt may be answered again, and the thread is read
    /// again in case someone else answered it or the turn ended.
    PermissionAnswerFailed {
        turn_id: ChatTurnId,
        request_id: String,
        message: Option<String>,
    },
    /// `chat.removedCaptures` answered for [`Effect::LoadRemovedCaptures`].
    RemovedCapturesLoaded {
        chat_id: ChatId,
        paths: Vec<String>,
    },
    /// What "Allow on every run of <automation>" offers on the request, read with
    /// [`Effect::LoadAutomationOffer`] (plan 01a2804e); none when the turn is not the automation's,
    /// or the read failed.
    AutomationOfferLoaded {
        turn_id: ChatTurnId,
        request_id: String,
        offer: Option<AutomationGrantOffer>,
    },
    /// The hooks a pending prompt's `git push` would run (plan 01a29438).
    PushHooksLoaded {
        turn_id: ChatTurnId,
        request_id: String,
        hooks: Vec<PushConfirmation>,
    },
    /// What "Always allow in this repository" offers on the request, read with
    /// [`Effect::LoadRepositoryOffer`] (plan 01a29438); none when nothing can be saved, or the
    /// read failed.
    RepositoryOfferLoaded {
        turn_id: ChatTurnId,
        request_id: String,
        offer: Option<RepositoryGrantOffer>,
    },
    /// Answer a clarifying question on a running turn: `answers` maps each question to its
    /// answer, `None` declines it.
    QuestionAnswerTapped {
        turn_id: ChatTurnId,
        request_id: String,
        answers: Option<QuestionAnswers>,
        /// The uploaded files that go with the answers; a question with one needs no words.
        attachments: QuestionAttachments,
    },
    QueueEditTapped {
        turn_id: ChatTurnId,
        prompt: String,
    },
    QueueRemoveTapped {
        turn_id: ChatTurnId,
    },
    /// Hand a queued message to the running turn without stopping it (`chat.steer`).
    QueueSteerTapped {
        turn_id: ChatTurnId,
    },
    QueueSendNowTapped {
        turn_id: ChatTurnId,
    },
    /// A button of the usage-limit card on the latest turn.
    UsageLimitTapped(UsageLimitAction),
    RetryTapped {
        turn_id: ChatTurnId,
    },
    /// A call changed a turn (stop, edit, send now).
    TurnChanged {
        turn: ChatTurn,
    },
    QueueRemoved {
        turn_id: ChatTurnId,
    },
    /// A `chat.send` went through (the composer's, or Retry's): the new turn, and for a new chat
    /// the chat itself, which this conversation then adopts.
    Sent {
        sent: Box<ChatSent>,
    },
    ActionFailed {
        message: Option<String>,
    },
    /// `chat.app.resolveMany` answered (plan 01a2344c): per tool call its app, none (its tool has
    /// none), or why it could not be resolved. `generation` echoes [`Effect::ResolveApps`].
    AppsResolved {
        generation: u64,
        answers: Vec<ChatAppResolution>,
    },
    /// A sandboxed surface's content (the app or visual of tool call `call_id`) sent `json`, as the
    /// UI's relay passed it on. `dark` is whether the UI shows dark now.
    SurfaceMessage {
        call_id: String,
        json: String,
        dark: bool,
    },
    /// `chat.app.callTool` answered a call an app made as its request `request_id`.
    AppToolAnswered {
        call_id: String,
        request_id: Value,
        result: Result<Value, String>,
    },
    /// The user answered ask `ask_id` of the surface of tool call `call_id`.
    AppAskAnswered {
        call_id: String,
        ask_id: u64,
        choice: PermissionChoice,
    },
    /// The user expanded surface `call_id` (an app or a visual) to fill the window. An app is told
    /// so; the one full screen before it goes back inline.
    EnterAppFullscreen {
        call_id: String,
    },
    /// The user closed the full screen app: it is shown inline again, and told so.
    LeaveAppFullscreen,
    /// A file a surface saved was written (`Ok` is the file name it was saved under) or not.
    /// `request_id` is the app's request, to answer; none for a visual's.
    AppFileSaved {
        call_id: String,
        request_id: Option<Value>,
        result: Result<String, String>,
    },
    /// `chat.children` answered (plan 01a2344c): the chats this chat's agent delegated, for the
    /// drawer's Agents section. `generation` echoes [`Effect::LoadChildren`].
    ChildrenLoaded {
        generation: u64,
        children: Vec<ChatChild>,
    },
    /// Allow or deny a delegated chat's tool prompt that bubbled up into this chat (plan
    /// 01a2344c). The answer goes to the child.
    ChildPermissionAnswerTapped {
        child_chat_id: ChatId,
        child_turn_id: ChatTurnId,
        request_id: String,
        choice: PermissionChoice,
    },
    /// `chat.issueLinks` (or a link or unlink) answered with the chat's linked issues.
    IssueLinksLoaded {
        chat_id: ChatId,
        links: Vec<ChatIssueLink>,
    },
    /// The daemon said chat `chat_id` changed (the chat list's stream): its links may have.
    ChatChanged {
        chat_id: ChatId,
    },
    /// The sidebar has a fresher row of the chat on screen (archived, unarchived, settled, ...).
    ChatRowChanged {
        chat: Box<Chat>,
    },
    /// A send to the chat on screen was refused with `CHAT_ARCHIVED`: it was archived since this
    /// screen loaded it. The archived bar replaces the composer.
    ArchivedOnSend,
    /// An issue URL was pasted into the composer of a chat that can link it: link it.
    LinkIssue {
        reference: String,
    },
    /// A linked issue's chip's remove button.
    UnlinkIssueTapped {
        repository_id: RepositoryId,
        key: String,
    },
    /// A chat menu entry or `/` command: clear, compact or restart the agent session.
    SessionCommandTapped(SessionCommand),
    /// The command went through: clear and restart answer with the session change (compact with
    /// none: its turn runs, and the change follows on the stream).
    SessionCommandDone {
        change: Option<AgentSessionChange>,
    },
    /// The changes panel (OT plan a2a61f62). `chat_id` is the chat an answer is for (`None` for
    /// the user's own input): an answer for another chat is dropped.
    Changes {
        chat_id: Option<ChatId>,
        event: chat_changes::Event,
    },
    /// The bar's Undo after Edit from here.
    UndoEditTapped,
    /// Pause, Resume or Clear on the goal's strip, or as `/goal <word>`.
    GoalControlTapped(GoalAction),
    GoalControlled {
        chat_id: ChatId,
        goal: Option<ChatGoal>,
    },
    /// `/goal` alone: open the strip, or say there is no goal.
    GoalShown,
    /// The strip's criteria clicked: all of it, or one line.
    GoalDetailsToggled,
    UndoEditDone {
        chat_id: ChatId,
        outcome: Result<(), ClientFailure>,
    },
    /// The rewind picker.
    Rewind {
        chat_id: Option<ChatId>,
        event: rewind::Event,
    },
    /// The "Attach to plan…" picker (plan 01a27cfe), asked by the user (`chat_id` `None`) or
    /// answered by the daemon.
    AttachVisual {
        chat_id: Option<ChatId>,
        event: attach_visual::Event,
    },
    /// The "Continue on another machine…" picker (plan 01a2a1cb, R13), asked by the user
    /// (`chat_id` `None`) or answered by the daemon.
    ContinueOn {
        chat_id: Option<ChatId>,
        event: continue_on::Event,
    },
    /// The repositories of the thread: adding more, and the queued ones.
    ThreadRepositories {
        chat_id: Option<ChatId>,
        event: thread_repositories::Event,
    },
    /// Open or close one activity group (a closed one opens, an open one closes).
    ToggleActivityGroup {
        group_id: String,
    },
    /// Open or close one step's detail inside a group.
    ToggleActivityStep {
        group_id: String,
        step_id: String,
    },
    /// Open every activity group of the thread, or close them all when every one is open.
    ToggleAllActivityGroups,
    /// Pick which steps an open activity line lists.
    SetActivityFilter {
        group_id: String,
        filter: ActivityFilter,
    },
    /// The failure badge on a folded activity line: open it on the Failed filter with its first
    /// failed step open.
    ShowActivityFailures {
        group_id: String,
    },
    /// A turn's "12 steps hidden" line: show everything of that turn, or hide it again. The
    /// visibility choice stays.
    ToggleHiddenSteps {
        turn_id: String,
    },
    /// Open or close a resolved question's or permission request's full card.
    ToggleResolvedCard {
        card_id: String,
    },
    /// "Not now" on a worktree approval prompt.
    DismissWorktreePrompt {
        repository_id: RepositoryId,
    },
    /// A repository's create command was approved (`true`) or its approval withdrawn (`false`):
    /// its prompt goes away, or comes back.
    WorktreeApprovalChanged {
        repository_id: RepositoryId,
        approved: bool,
    },
}

/// A tool call with its result, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallView {
    pub id: String,
    pub name: String,
    pub category: ToolCategory,
    /// One line: the command, the path, the pattern or the URL.
    pub summary: String,
    /// The call's input as pretty JSON.
    pub input: String,
    /// The result, or while the call is [`pending`](Self::pending) the latest lines it has
    /// printed, from an agent that streams them.
    pub output: Option<String>,
    pub is_error: bool,
    /// No result yet.
    pub pending: bool,
}

/// How a turn ended, for its footer.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageView {
    /// "$0.12", when the agent reported a cost.
    pub cost_label: Option<String>,
    pub cost_usd: Option<f64>,
    /// How many agent turns the run took.
    pub agent_turns: Option<u32>,
    /// "$0.12 · 3 steps".
    pub label: String,
}

/// One part of a turn's reply, in the order it happened.
// A view rebuilt every frame; its UniFFI record mirrors these fields one to one, so a box would
// only add an indirection the bindings cannot express.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum TurnItemView {
    Text {
        doc: Document,
    },
    /// A run of thoughts and tool calls between two pieces of assistant text, folded into one
    /// summary (see [`ActivityGroupView`]). Closed until the user opens it
    /// (`Intent::ToggleActivityGroup`).
    Activity {
        group: ActivityGroupView,
    },
    PermissionDenied {
        tool: String,
        /// The tool in words: "Register plan run (openthrottle)"; "Bash".
        tool_label: String,
        message: String,
    },
    /// A notice from the daemon, not the agent: an MCP server left out of the turn, say.
    Warning {
        message: String,
    },
    /// Every MCP server left out of the turn, as one collapsed notice: `summary` ("3 MCP servers
    /// were left out of this run") is the header, and `lines` expand under it, one per reason.
    /// Shown on a thread's first turn and later only when the set changes. A single server is a
    /// plain [`Self::Warning`] instead.
    McpSkipped {
        summary: String,
        lines: Vec<McpSkippedLineView>,
    },
    /// A visual the agent published with ot-mcp's `show_visual` (plan 01a2344c), in place of the
    /// tool call: draw `html` in the sandboxed surface (`sandbox::document`). It stays where the
    /// agent made it, so it sits above the reply it wrote next.
    Visual {
        /// The tool call's id: stable, so a UI keeps the frame across updates.
        id: String,
        title: Option<String>,
        /// What assistive technology calls it: "Visual: Build times", or "Visual".
        label: String,
        html: String,
        /// The user expanded it (`Intent::EnterAppFullscreen`): draw it as a full screen
        /// [`TurnItemView::App`] is drawn, in the same frame.
        fullscreen: bool,
    },
    /// The MCP App a tool call shows (plan 01a2344c), right below the call. Draw `state`'s HTML in
    /// the sandboxed surface, send what the content posts as `Intent::SurfaceMessage` with this
    /// `id`, and post `outbox` into it, oldest first, each message once.
    App {
        /// The tool call's id.
        id: String,
        /// What assistive technology calls it: "App: show_forecast (demo)".
        label: String,
        state: AppSurfaceView,
        outbox: Vec<String>,
        /// The app asked to fill the window (`ui/request-display-mode`), or the user expanded it
        /// (`Intent::EnterAppFullscreen`): draw it over the chat, keeping the same frame, with a
        /// close button that sends `Intent::LeaveAppFullscreen`. At most one surface is full
        /// screen at a time.
        fullscreen: bool,
    },
    /// A sandboxed surface (the app or visual of tool call `call_id`) is waiting for the user to
    /// allow or deny something it asked to do (plan 01a2344c): the chat's approval card, "Allow
    /// {action}?". Answer it with `Intent::AnswerAppAsk`.
    AppAsk {
        call_id: String,
        ask: AppAskView,
        /// The ask can be answered now: the daemon is reachable.
        can_respond: bool,
    },
    /// Something a surface asked to do, and what the user answered.
    AppAskDecided {
        decided: AppDecidedView,
    },
    /// The agent is waiting for the user to allow or deny `tool`: shown while the turn runs and the
    /// request has no answer. Answer it with the `AnswerPermission` intent.
    PermissionPrompt {
        request_id: String,
        tool: String,
        /// What the call does, in words: the command, the file, the URL (see [`permission_summary`]).
        summary: String,
        /// The call's input as pretty JSON. Read-only: the user cannot edit it.
        input: String,
        /// The agent's own account of why it asks.
        reason: Option<String>,
        /// The path outside the chat's folders the call needs, when that is why it asks.
        blocked_path: Option<String>,
        /// An answer is on its way: disable the buttons.
        in_flight: bool,
        /// The prompt can be answered now: the turn runs and the daemon is reachable.
        can_respond: bool,
        /// The card's wording: title, why it waits, how long, and the keys of its buttons.
        card: PermissionCardView,
    },
    /// A permission request that has an answer, or whose turn ended without one.
    PermissionResolved {
        /// Stable: with `open`, what `Intent::ToggleResolvedCard` takes.
        id: String,
        tool: String,
        /// The tool in words: "Register plan run (openthrottle)"; "Bash".
        tool_label: String,
        summary: String,
        outcome: PermissionOutcome,
        /// The deny message the user gave.
        message: Option<String>,
        /// What was asked and answered, in one line: "Allowed Bash: cargo test".
        line: String,
        /// The full card is showing: the user's choice, closed by default.
        open: bool,
        /// It was allowed on every run of an automation from this card (plan 01a2804e): the line
        /// says so, and links to the automation's editor, where the entry is removed. Known only to
        /// the app that answered, while it shows the thread.
        automation: Option<AutomationGrantedView>,
    },
    /// The agent is waiting for the user to answer `questions`: shown while the turn runs and the
    /// question is open, under every access mode. Answer it with the `AnswerQuestion` intent.
    QuestionPrompt {
        request_id: String,
        questions: Vec<QuestionView>,
        /// An answer is on its way: disable the card.
        in_flight: bool,
        /// The question can be answered now: the turn runs and the daemon is reachable.
        can_respond: bool,
        /// The card's wording and how long it has waited.
        card: QuestionCardView,
    },
    /// A question that was answered, declined, or left open when its turn ended. `replies` holds
    /// each question, with its answer when there is one (empty otherwise).
    QuestionResolved {
        /// Stable: with `open`, what `Intent::ToggleResolvedCard` takes.
        id: String,
        replies: Vec<QuestionReply>,
        outcome: QuestionOutcome,
        /// What was asked and answered, in one line: "Which database? Postgres".
        line: String,
        /// The full card is showing: the user's choice, closed by default.
        open: bool,
    },
    /// The agent waits for a secret (plan 01a2c5bb). Answer it with the `AnswerSecret` intent; what
    /// is typed is the field's alone and is in no view.
    SecretPrompt {
        request_id: String,
        in_flight: bool,
        /// It can be answered now: the turn runs and the daemon is reachable.
        can_respond: bool,
        card: SecretCardView,
    },
    /// A secret request that ended, as one line.
    SecretResolved {
        id: String,
        /// "Saved STRIPE_KEY for this thread", "Declined: STRIPE_KEY" or "Expired: STRIPE_KEY".
        line: String,
        outcome: SecretCardOutcome,
        /// What became of the file since: "File removed" or "File expired"; else empty.
        file_note: String,
        /// The file while it is there: `Intent::RemoveSecret` takes it.
        secret_id: Option<String>,
        can_remove: bool,
    },
    /// The agent delegated a task to a child chat (plan 01a2344c): a card that opens it
    /// (`Intent::OpenChat` / `SelectChat` with `chat_id`).
    Child {
        chat_id: String,
        title: String,
        /// "codex · gpt-6-luna · new worktree".
        detail: String,
    },
    /// A subagent the agent started itself (OT plan 95d8cd91): a card with its title, state and
    /// step count that opens its read-only thread.
    Subagent {
        chat_id: String,
        title: String,
        /// "Running", or "Done · 3 steps".
        detail: String,
    },
    /// A delegated chat asks for a tool's permission or a question's answer (plan 01a2344c),
    /// labelled with the child. A tool prompt is answered here with `Intent::AnswerChildPermission`;
    /// a question is answered in the child, which `child_chat_id` opens.
    ChildAsk {
        child_chat_id: String,
        child_title: String,
        child_turn_id: String,
        request_id: String,
        /// "Write the docs asks to use Bash", "… asks a question" or "… asks for a secret".
        label: String,
        /// The tool's exact name, when `label` says it in words; else empty.
        tool_name: String,
        /// The command, file or URL; or the (first) question.
        summary: String,
        is_question: bool,
        /// "Allowed", "Denied", "Answered", "Declined", "Stopped" or "Interrupted" once settled.
        outcome: Option<String>,
        /// An answer is on its way: disable the buttons.
        in_flight: bool,
        /// Allow and Deny can be used now.
        can_respond: bool,
    },
}

/// One choice of a [`QuestionView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOptionView {
    pub label: String,
    pub description: Option<String>,
    /// The number key that picks it (`1` to `9`, counted across the card's questions); none past
    /// the ninth option.
    pub key_hint: Option<String>,
}

/// A clarifying question, ready to draw: pick one option (several when `multi_select`) or answer
/// in your own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionView {
    pub question: String,
    /// The files picked for its answer, as the composer's chips are.
    pub files: Vec<ComposerAttachmentView>,
    /// Why the last files picked for it were refused.
    pub file_error: Option<String>,
    /// A short label for it, when the agent gave one.
    pub header: Option<String>,
    pub options: Vec<QuestionOptionView>,
    pub multi_select: bool,
}

/// A question and its answer: what [`crate::Intent::AnswerQuestion`] sends, and what an answered
/// question shows. `answer` is the picked labels joined with ", ", or the user's own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionReply {
    pub question: String,
    pub answer: String,
    /// The files an answered question carried. Ignored by [`crate::Intent::AnswerQuestion`],
    /// which sends the ones picked on the card.
    pub files: Vec<TurnAttachmentView>,
}

/// A request allowed on every run of an automation, on its answered line (plan 01a2804e, Q18).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationGrantedView {
    /// Open the automation's editor with `Intent::OpenAutomationEditor { automation_id }`.
    pub automation_id: String,
    pub automation_name: String,
    /// The entry added, in code type: `git log *`.
    pub entry: String,
    /// The link's words: "Edit automation".
    pub link_label: String,
}

/// How a question ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionOutcome {
    Answered,
    /// The user chose not to answer.
    Declined,
    /// The turn was stopped while the question was open.
    Cancelled,
    /// The daemon stopped, or the run was lost, while the question was open.
    Interrupted,
    /// Nobody answered in time in an automation run, so the agent was told no answer came.
    Unanswered,
}

/// How a permission request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionOutcome {
    Allowed,
    /// An "always allow in this thread" rule allowed it; nobody was asked.
    AllowedByRule,
    /// The allowed commands of the automation that started the turn allowed it; nobody was asked.
    AllowedByAutomation,
    /// An "always allow in this repository" rule covered it: nobody was asked (plan 01a29438).
    AllowedByRepositoryRule,
    Denied,
    /// The turn was stopped while the request was pending.
    Cancelled,
    /// The daemon stopped, or the run was lost, while the request was pending.
    Interrupted,
    /// Nobody answered in time in an automation run, so it was refused.
    Unanswered,
}

/// One prompt and its reply.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnView {
    pub id: String,
    pub seq: i64,
    /// The prompt as sent, for copying.
    pub prompt: String,
    /// The prompt cut into text and `@path` file mentions, for drawing.
    pub prompt_segments: Vec<PromptSegment>,
    pub status_label: String,
    pub tone: Tone,
    pub is_running: bool,
    pub items: Vec<TurnItemView>,
    /// The running turn's text so far, until its stored text arrives.
    pub streaming: Option<Document>,
    pub usage: Option<UsageView>,
    /// Why the turn did not finish, when it did not.
    pub failure: Option<String>,
    /// The actions under a usage limit the thread's latest turn stopped on (plan 01a29ab9): send
    /// `Intent::UsageLimit`. `None` on every other turn, and on an archived thread.
    pub usage_limit: Option<UsageLimitView>,
    pub can_retry: bool,
    pub retry_disabled_reason: Option<String>,
    pub created_at_ms: i64,
    /// What the turn was billed to, ready to draw: `Claude Max: you@org`, `Codex (ChatGPT Plus):
    /// you@org` or `API key`. `None` while the turn is queued, and when its login could not be told.
    pub billed_account: Option<String>,
    /// A new agent session begins with this turn: draw this line above it.
    pub divider: Option<SessionDividerView>,
    /// A rewind's marker (OT plan a2a61f62), not a prompt: draw it as its own row, not as a
    /// message to the agent. `prompt` holds its text ("Rewound to before turn 3"), `items` is
    /// empty, and `rewind_label` is "Undo this rewind".
    pub is_rewind_marker: bool,
    /// Set on a goal turn, or on the turn otd sent after a restart ("Resumed after restart"), to
    /// mark its prompt as not typed by the user.
    pub goal_label: Option<String>,
    /// The footer under the message: when it was sent ("11:40 AM", with the day when it was not
    /// today), then "Rewind to here" and "Copy". Quiet until the message is hovered or focused.
    pub time_label: String,
    /// The turn's Rewind action: "Rewind to here", or "Undo this rewind" on a marker. Send
    /// `RewindInput::Start { turn_id: id }` through `Intent::Rewind`.
    pub rewind_label: String,
    /// "Edit from here" on a message the user wrote, empty elsewhere. Allowed when `can_rewind`
    /// is, with `rewind_disabled_reason` otherwise.
    pub edit_label: String,
    /// What the action does, as its tooltip: "Rewind the thread to before this message".
    pub rewind_hint: String,
    pub can_rewind: bool,
    pub rewind_disabled_reason: Option<String>,
    /// "Copy": copies `prompt`.
    pub copy_label: String,
    /// The images the turn sent, in order: thumbnails under the prompt. Draw each from the image
    /// cache by its `id` once `loaded`.
    pub attachments: Vec<TurnAttachmentView>,
    /// What the visibility choice left out of this turn, as one quiet line. Send
    /// `Intent::ToggleHiddenSteps` with the turn's `id`.
    pub hidden: Option<HiddenView>,
    /// The messages sent into the turn while it ran, in the order the agent took them.
    pub steered: Vec<SteeredView>,
    /// "View changes (3 files)" at the end of a finished turn that edited files and still has a
    /// snapshot: open the changes on this turn's base.
    pub changes_link: Option<TurnChangesLinkView>,
}

/// A finished turn's link to what it changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnChangesLinkView {
    /// "View changes (3 files)".
    pub label: String,
    /// The base to open the changes on: send `ChangesInput::SetBase` and open the changes beside
    /// the chat (`ChangesInput::SetPane`).
    pub base: crate::chat_changes::ChangesBaseChoice,
}

/// A message the user sent into the running turn (`chat.steer`): a message of theirs among the
/// turn's items.
#[derive(Clone, Debug, PartialEq)]
pub struct SteeredView {
    /// It is drawn before the item at this index, after them all when this is their number.
    pub before: u32,
    /// The message as sent.
    pub prompt: String,
    /// The message cut into text and `@path` file mentions, for drawing.
    pub prompt_segments: Vec<PromptSegment>,
    /// The files sent with it.
    pub attachments: Vec<TurnAttachmentView>,
}

/// A follow-up waiting behind the running turn.
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedTurnView {
    pub id: String,
    /// Its place in the queue, from 1: the order the messages are sent in.
    pub number: u32,
    pub prompt: String,
    /// When it goes, beside the message: "Sends after this turn", or "Paused" while nothing runs.
    pub sends_label: String,
    pub can_edit: bool,
    pub can_remove: bool,
    pub can_send_now: bool,
    /// Hand it to the running turn without stopping it; `steer_hint` says why not when it
    /// cannot.
    pub can_steer: bool,
    pub steer_label: String,
    pub steer_hint: String,
    pub disabled_reason: Option<String>,
    /// "Edit", "Remove" and "Send now": the row's buttons (their accessible names). Each has a
    /// tooltip: `edit_hint`, `remove_hint`, and `send_now_hint`, which says it stops the running
    /// turn.
    pub edit_label: String,
    pub remove_label: String,
    pub send_now_label: String,
    pub edit_hint: String,
    pub remove_hint: String,
    pub send_now_hint: String,
}

/// The heading of the queued messages above the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueHeaderView {
    /// "Queued".
    pub title: String,
    /// How many wait: "2".
    pub count: String,
    /// "sent in order when this turn ends", or why they are paused.
    pub summary: String,
}

/// An issue linked to the chat, drawn as a chip above the composer. Its text goes to the agent
/// ahead of the next turn's prompt, once (`sent` after that).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedIssueChipView {
    /// With `key`, what `UnlinkChatIssue` and `OpenLinkedIssue` take.
    pub repository_id: String,
    /// The tracker's key (`42`, `ENG-42`).
    pub key: String,
    /// `#42` on a forge, `ENG-42` otherwise: the chip's label.
    pub display_key: String,
    /// The title when it was linked (a tooltip, or beside the key where there is room).
    pub title: String,
    /// The issue's page on the tracker.
    pub url: String,
    /// A turn has carried it to the agent; until then it goes with the next one.
    pub sent: bool,
    /// The remove button's accessible label: "Unlink #42".
    pub remove_label: String,
}

/// What a link to a recording the retention setting deleted reads (Settings › Storage).
pub const REMOVED_CAPTURE_LABEL: &str = "Recording removed by the retention setting";

/// The conversation with its composer, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatView {
    /// The thread's agent feedback reports, oldest first (plan 01a2d21b).
    pub agent_feedback: Vec<crate::agent_feedback::AgentFeedbackThreadCard>,
    /// What Edit from here hid, while Undo can still bring it back.
    pub edit_undo: Option<EditUndoView>,
    /// The thread's goal, for the strip above the composer.
    pub goal: Option<GoalView>,
    /// The archived bar, in place of the composer, on an archived chat: `composer` cannot send
    /// then. `None` on every other chat.
    pub archived: Option<ArchivedBarView>,
    /// The read-only bar, in place of the composer, on a subagent's thread (OT plan 95d8cd91):
    /// `composer` cannot send then. `None` on every other chat.
    pub native_subagent: Option<NativeSubagentBarView>,
    /// The bar that says why an imported session cannot be resumed (plan 01a29eb2), in place of
    /// the composer: `composer` cannot send then. `None` on every other chat.
    pub history_only: Option<HistoryOnlyBarView>,
    /// The line above the composer of a snoozed chat, with a Wake button; its composer works, and
    /// a send wakes it. Filled in by the app, which knows the time zone.
    pub snoozed: Option<crate::snooze::SnoozedBarView>,
    /// `None` for a chat not started yet.
    pub chat_id: Option<String>,
    pub title: String,
    pub is_new: bool,
    pub turns: Vec<TurnView>,
    pub queued: Vec<QueuedTurnView>,
    /// Why queued follow-ups are not running, when they are not.
    pub queue_note: Option<String>,
    /// The queue's heading; none while nothing is queued.
    pub queue_header: Option<QueueHeaderView>,
    pub phase: ChatPhase,
    /// "Thinking…", "Running Bash…", "Writing…", or empty when idle.
    pub phase_label: String,
    pub loading: bool,
    pub can_load_earlier: bool,
    pub loading_earlier: bool,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<String>,
    /// The thread's one live status: the strip above the composer, drawn in every state at the
    /// same height. The transcript repeats none of it.
    pub status_strip: StatusStripView,
    pub stale: bool,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub composer: ComposerView,
    /// The chat's "Copy …" actions (PR link when its agent opened one, chat link, id), for its
    /// header menu and inspector; empty for a chat not started yet.
    pub copy_actions: Vec<CopyActionView>,
    /// The session drawer's sections (OT plan 180bae08). None until the daemon has sent the chat's
    /// session (and for a chat not started yet, until the composer's capabilities have loaded).
    pub drawer: Option<DrawerView>,
    /// The drawer is open: the user's last choice for this width class, else the class's default.
    pub drawer_open: bool,
    /// Focus the composer whenever this appears or changes while not 0. It changes each time a
    /// new thread is asked for (⌘N, New Thread, the palette) and is 0 on every other thread, so
    /// selecting an existing one never takes focus from the list.
    pub focus_composer: u64,
    /// Text selected in a reply can be cited (`Intent::CiteReply`): this thread's composer is on
    /// screen and takes a quote chip.
    pub can_cite: bool,
    /// A new agent session began after the last turn and has none yet: draw this line below it.
    pub trailing_divider: Option<SessionDividerView>,
    /// The project actions run from the composer while the thread was open, oldest first: draw
    /// each below the turn it names.
    pub action_runs: Vec<ActionRunNoteView>,
    /// The chat menu's session entries: clear, compact and restart.
    pub session_actions: Vec<SessionActionView>,
    /// A link a sandboxed surface asked to open (plan 01a2344c): open it in the browser each time
    /// its token changes.
    pub open_link: Option<OpenLinkView>,
    /// The issues linked to the chat, oldest first: chips above the composer. A chip opens the
    /// issue (`OpenLinkedIssue`, or its `url` in the browser) and its remove button sends
    /// `UnlinkChatIssue`. Empty for a chat not started yet.
    pub linked_issues: Vec<LinkedIssueChipView>,
    /// Shown with the chips while any of them is not sent yet: the next message carries it.
    pub linked_issues_hint: Option<String>,
    /// The recordings the retention setting deleted that this thread may link to, by path: a link to
    /// one reads [`REMOVED_CAPTURE_LABEL`] and opens nothing.
    pub removed_captures: Vec<String>,
    /// What the chat changed in each repository, with Commit, Push and Open pull request
    /// (OT plan a2a61f62). Send `Intent::Changes`.
    pub changes: ChangesView,
    /// The thread's Browser pane (plan 01a27bad), drawn while `changes.pane` shows it. Send
    /// `Intent::BrowserPane`.
    pub browser: crate::browser_pane::BrowserPaneView,
    /// The thread's Devices pane (plan 01a2a1bd); the app fills it. A UI sends
    /// `Intent::DevicesPane`.
    pub devices: crate::devices_pane::DevicesPaneView,
    /// The agent's browser tabs (plan 01a27bad): floating over the chat, or docked at the top of
    /// the Browser pane. Send `Intent::AgentTabs` with the `Thread` slot.
    pub agent_tabs: crate::agent_preview::AgentTabsView,
    /// The rewind picker, while one is under way. Send `Intent::Rewind`.
    pub rewind: Option<RewindView>,
    /// The plan picker of a visual's Attach to plan, while one is open. Send
    /// `Intent::AttachVisual`.
    pub attach_visual: Option<AttachVisualView>,
    /// The picker of "Continue on another machine…", while one is open. Send
    /// `Intent::ContinueOn`.
    pub continue_on: Option<ContinueOnView>,
    /// A thread that was moved: this banner replaces its composer ("Continued on Studio"), with a
    /// link to the new thread (`Intent::OpenLink`).
    pub continued: Option<ContinuedBarView>,
    /// The thread's menu and ⌘K offer "Continue on another machine…": the thread is idle and
    /// a machine is linked.
    pub can_continue_on: bool,
    /// The thread's repositories: add more, and the queued ones. Send
    /// `Intent::ThreadRepositories`.
    pub thread_repositories: ThreadRepositoriesView,
    /// A repository the thread's worktree could not make because its create command is not
    /// approved yet: offer the approval (`Intent::OpenWorktreeApproval`).
    pub worktree_prompts: Vec<WorktreePromptView>,
    /// Where the thread stands (Working, Needs you, Done …); none for a thread not started yet
    /// and one that has not run.
    pub status: Option<ThreadStatusView>,
    /// The thread screen's title-bar toolbar; the app builds it (empty on the plan dock's thread).
    pub toolbar: RouteToolbarView,
    /// Show the strip under the toolbar: more than one repository, or a linked issue. The app
    /// decides (`thread_chrome::strip_visible`); false where the app has not looked.
    pub strip_visible: bool,
    /// The new thread page's setup strip and cards: set for a thread not started (and not the
    /// plan dock's), where the UI draws it in place of the empty conversation.
    pub new_thread: Option<crate::new_thread::NewThreadView>,
    /// Drawn in place of the whole thread when this app cannot show it: the daemon has no such
    /// thread, or a link said it is on a linked machine. Filled in by the app.
    pub missing: Option<crate::missing_thread::MissingThreadView>,
    /// "Side chat of <parent>" above the turns of a fork (plan 01a29ab9), with a link back. Filled
    /// in by the app, which knows the parent's title.
    pub side_chat_of: Option<crate::side_chat::SideChatOfView>,
    /// Add to chat on a side chat's or subagent's replies (plan 01a29ab9); `None` on a thread
    /// with no parent. Filled in by the app, which knows the parent.
    pub add_to_chat: Option<crate::add_to_chat::AddToChatView>,
    /// The find bar over the thread, while it is open (plan 01a29e9f). Send `Intent::SetThreadFindQuery`
    /// and its siblings.
    pub find: Option<ThreadFindView>,
}

/// What replaces the composer on a native subagent's thread: why it is read-only, and a way to the
/// thread that started it (`Intent::OpenChat`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSubagentBarView {
    pub message: String,
    pub action_label: String,
    /// The thread that started it; `None` when it has gone.
    pub parent_chat_id: Option<String>,
}

/// The bar's text on a subagent's thread.
pub const NATIVE_SUBAGENT_BAR_TEXT: &str =
    "A subagent of this thread\u{2019}s agent \u{b7} read-only";

/// What replaces the composer on an archived chat: "Archived · Unarchive to reply", with an
/// Unarchive button (`Intent::UnarchiveChat`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivedBarView {
    pub message: String,
    pub action_label: String,
}

/// What replaces the composer on an imported chat that cannot be resumed in place: why. The chat
/// stays searchable and readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryOnlyBarView {
    pub message: String,
}

impl HistoryOnlyBarView {
    fn of(reason: ot_client::domain::ImportHistoryReason) -> Self {
        Self {
            message: format!(
                "History only \u{b7} {}, so it cannot be resumed here",
                Self::why(reason)
            ),
        }
    }

    fn why(reason: ot_client::domain::ImportHistoryReason) -> &'static str {
        use ot_client::domain::ImportHistoryReason as Reason;
        match reason {
            Reason::FolderGone => "its folder is no longer on this Mac",
            Reason::Subfolder => "it ran in a subfolder of a checkout",
            Reason::NotGit => "its folder is not a Git repository",
            Reason::NoFolder => "the session recorded no folder",
        }
    }

    /// The details column's value: "History only: its folder is no longer on this Mac".
    #[must_use]
    pub fn reason_label(reason: ot_client::domain::ImportHistoryReason) -> String {
        format!("History only: {}", Self::why(reason))
    }
}

/// The composer's reason it cannot send on an archived chat, and the bar's text.
pub const ARCHIVED_BAR_TEXT: &str = "Archived · Unarchive to reply";

/// One line of the skipped-servers notice: servers that share a reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSkippedLineView {
    /// "MCP servers `github`, `github-2` were left out of this run: …".
    pub text: String,
    /// The servers on the line, each with its link.
    pub servers: Vec<McpSkippedServerView>,
}

/// A skipped server and where to fix it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSkippedServerView {
    pub name: String,
    /// The repository whose Agent setup holds the server: send
    /// `Intent::OpenRepositoryAgentSetup { repository_id }`. Empty when the turn had none (no
    /// link).
    pub repository_id: String,
}

/// A worktree create command waiting for approval, as the thread reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreePromptView {
    pub repository_id: String,
    /// The repository's name, when the app knows it.
    pub repository_name: String,
    /// The daemon's sentence.
    pub message: String,
    /// "Review and approve": send `Intent::OpenWorktreeApproval { repository_id }`.
    pub action_label: String,
    /// "Not now": send `Intent::DismissWorktreePrompt { repository_id }`.
    pub dismiss_label: String,
}

/// A tool call's details, owned, so the apps can change while they are read.
struct OwnedCall {
    turn_id: ChatTurnId,
    visual: bool,
    input: Value,
    result: Option<(String, bool)>,
}

#[derive(Debug)]
struct ToolResult {
    output: String,
    is_error: bool,
    /// When the result arrived.
    at_ms: i64,
}

#[derive(Debug)]
enum Item {
    Text {
        event_id: i64,
        doc: Document,
        /// The Markdown it was parsed from: what Add to chat quotes ([`replies`]).
        source: String,
    },
    Thinking {
        event_id: i64,
        text: String,
    },
    Tool {
        event_id: i64,
        call_id: String,
        name: String,
        input: Value,
        result: Option<ToolResult>,
    },
    Denied {
        event_id: i64,
        tool: String,
        message: String,
    },
    McpSkipped {
        event_id: i64,
        servers: Vec<McpSkipped>,
        repository_id: Option<RepositoryId>,
    },
    Warning {
        event_id: i64,
        message: String,
        /// The repository whose own worktree `create` command or `setup` list was not run for
        /// want of approval.
        unapproved_create: Option<RepositoryId>,
    },
    Permission {
        event_id: i64,
        request_id: String,
        tool: String,
        input: Value,
        description: Option<String>,
        blocked_path: Option<String>,
        resolution: Option<Resolution>,
        /// An answer was sent and its `permissionResolved` has not arrived.
        in_flight: bool,
    },
    Question {
        event_id: i64,
        request_id: String,
        questions: Vec<Question>,
        answer: Option<Answered>,
        /// An answer was sent and its `questionAnswered` has not arrived.
        in_flight: bool,
    },
    Secret {
        event_id: i64,
        request_id: String,
        ask: SecretAsk,
        outcome: Option<SecretOutcome>,
        /// An answer was sent and its `secretResolved` has not arrived.
        in_flight: bool,
    },
    Steered {
        event_id: i64,
        text: String,
        attachments: Vec<Attachment>,
    },
    Finished {
        event_id: i64,
        outcome: ChatRunOutcome,
        cost_usd: Option<f64>,
        turns: Option<u32>,
    },
    Child {
        event_id: i64,
        started: ChildStarted,
    },
    /// A subagent the agent started itself, with how it ended once it has.
    Subagent {
        event_id: i64,
        started: SubagentStarted,
        ended: Option<SubagentEnded>,
    },
    ChildAsk {
        event_id: i64,
        child_chat_id: ChatId,
        child_title: String,
        child_turn_id: ChatTurnId,
        request_id: String,
        /// The tool, or none for a question or a secret.
        tool: Option<String>,
        secret: bool,
        summary: String,
        outcome: Option<String>,
        in_flight: bool,
    },
}

impl Item {
    const fn event_id(&self) -> i64 {
        match self {
            Self::Text { event_id, .. }
            | Self::Thinking { event_id, .. }
            | Self::Tool { event_id, .. }
            | Self::Denied { event_id, .. }
            | Self::Warning { event_id, .. }
            | Self::McpSkipped { event_id, .. }
            | Self::Permission { event_id, .. }
            | Self::Question { event_id, .. }
            | Self::Secret { event_id, .. }
            | Self::Steered { event_id, .. }
            | Self::Finished { event_id, .. }
            | Self::Child { event_id, .. }
            | Self::Subagent { event_id, .. }
            | Self::ChildAsk { event_id, .. } => *event_id,
        }
    }
}

/// How a permission request was settled, from its `permissionResolved` event.
#[derive(Clone, Debug)]
struct Resolution {
    answer: PermissionAnswer,
    by: PermissionResolvedBy,
}

/// How a question was settled, from its `questionAnswered` event.
#[derive(Clone, Debug)]
struct Answered {
    answers: Option<QuestionAnswers>,
    files: Option<QuestionFiles>,
    by: PermissionResolvedBy,
}

#[derive(Debug)]
struct TurnState {
    turn: ChatTurn,
    items: Vec<Item>,
    /// Resolutions by request id, kept so a request folded after its answer (events can arrive
    /// out of order across a load and the stream) still shows answered.
    resolutions: HashMap<String, Resolution>,
    /// Question answers by request id, for the same reason.
    answered: HashMap<String, Answered>,
    /// How secret requests ended, by request id, for the same reason.
    secret_outcomes: HashMap<String, SecretOutcome>,
    /// How bubbled-up child requests ended, by the child's turn and request, for the same reason.
    child_outcomes: HashMap<(ChatTurnId, String), String>,
    /// The running text so far, from deltas no stored `text` event has superseded.
    partial: Option<String>,
    /// The latest lines each running call has printed, by call id, from the live stream: never
    /// cached, and dropped when the call's result arrives.
    outputs: HashMap<String, String>,
    /// The stored agent events folded into `items`, by id: what the offline cache keeps.
    events: Vec<ChatEvent>,
    /// When each event of the turn happened, by event id, for the steps' durations.
    times: HashMap<i64, i64>,
}

impl TurnState {
    fn new(turn: ChatTurn) -> Self {
        Self {
            turn,
            items: Vec::new(),
            resolutions: HashMap::new(),
            answered: HashMap::new(),
            secret_outcomes: HashMap::new(),
            child_outcomes: HashMap::new(),
            partial: None,
            outputs: HashMap::new(),
            events: Vec::new(),
            times: HashMap::new(),
        }
    }

    /// The open turn is mid-way through a stretch of thoughts and tool calls: its activity
    /// group's elapsed time moves.
    fn has_live_activity(&self) -> bool {
        self.is_open()
            && self.partial.as_deref().is_none_or(str::is_empty)
            && matches!(
                self.items.last(),
                Some(Item::Thinking { .. } | Item::Tool { .. })
            )
    }

    /// A permission request or question of the open turn has no answer yet: its waiting time moves.
    fn has_pending_request(&self) -> bool {
        self.is_open()
            && self.items.iter().any(|item| {
                matches!(
                    item,
                    Item::Permission {
                        resolution: None,
                        ..
                    } | Item::Question { answer: None, .. }
                        | Item::Secret { outcome: None, .. }
                )
            })
    }

    /// Waiting behind another turn: not started and with no job yet.
    fn is_waiting(&self) -> bool {
        self.turn.status == TurnStatus::Queued && self.turn.job_id.is_none()
    }

    /// Running, or about to (its job is written).
    fn is_open(&self) -> bool {
        match self.turn.status {
            TurnStatus::Running => true,
            TurnStatus::Queued => self.turn.job_id.is_some(),
            _ => false,
        }
    }

    fn push(&mut self, event_id: i64, at_ms: i64, event: ChatAgentEvent) {
        let at = self.items.partition_point(|i| i.event_id() <= event_id);
        match event {
            ChatAgentEvent::QuestionAsked {
                request_id,
                questions,
            } => {
                let answer = self.answered.get(&request_id).cloned();
                self.items.insert(
                    at,
                    Item::Question {
                        event_id,
                        request_id,
                        questions,
                        answer,
                        in_flight: false,
                    },
                );
            }
            ChatAgentEvent::QuestionAnswered {
                request_id,
                answers,
                files,
                by,
            } => {
                let settled = Answered { answers, files, by };
                for item in &mut self.items {
                    if let Item::Question {
                        request_id: id,
                        answer,
                        in_flight,
                        ..
                    } = item
                        && *id == request_id
                    {
                        *answer = Some(settled.clone());
                        *in_flight = false;
                    }
                }
                self.answered.insert(request_id, settled);
            }
            ChatAgentEvent::Text { text } => {
                self.partial = None;
                // A quiet run's whole reply: never a bubble (plan 01a2a1b8, Q1).
                if text.trim() == ot_client::domain::QUIET_TOKEN {
                    return;
                }
                self.items.insert(
                    at,
                    Item::Text {
                        event_id,
                        doc: ot_markdown::parse_for_view(&text),
                        source: text,
                    },
                );
            }
            ChatAgentEvent::Thinking { text } => {
                self.items.insert(at, Item::Thinking { event_id, text });
            }
            ChatAgentEvent::ToolCall { id, name, input } => self.items.insert(
                at,
                Item::Tool {
                    event_id,
                    call_id: id,
                    name,
                    input,
                    result: None,
                },
            ),
            ChatAgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => {
                self.outputs.remove(&id);
                let result = ToolResult {
                    output,
                    is_error,
                    at_ms,
                };
                let call = self.items.iter_mut().find_map(|item| match item {
                    Item::Tool {
                        call_id,
                        result: slot,
                        ..
                    } if *call_id == id => Some(slot),
                    _ => None,
                });
                match call {
                    Some(slot) => *slot = Some(result),
                    // The call was in a window that is not loaded: show the result alone.
                    None => self.items.insert(
                        at,
                        Item::Tool {
                            event_id,
                            call_id: id,
                            name: "Tool".to_owned(),
                            input: Value::Null,
                            result: Some(result),
                        },
                    ),
                }
            }
            ChatAgentEvent::PermissionDenied { tool, message } => self.items.insert(
                at,
                Item::Denied {
                    event_id,
                    tool,
                    message,
                },
            ),
            ChatAgentEvent::Warning {
                message,
                unapproved_create,
            } => {
                self.items.insert(
                    at,
                    Item::Warning {
                        event_id,
                        message,
                        unapproved_create,
                    },
                );
            }
            ChatAgentEvent::McpSkipped {
                servers,
                repository_id,
            } => self.items.insert(
                at,
                Item::McpSkipped {
                    event_id,
                    servers,
                    repository_id,
                },
            ),
            ChatAgentEvent::Steered {
                text, attachments, ..
            } => {
                // The reply so far is not this message's.
                self.partial = None;
                self.items.insert(
                    at,
                    Item::Steered {
                        event_id,
                        text,
                        attachments,
                    },
                );
            }
            ChatAgentEvent::PermissionRequested {
                request_id,
                tool,
                input,
                description,
                blocked_path,
            } => {
                let resolution = self.resolutions.get(&request_id).cloned();
                self.items.insert(
                    at,
                    Item::Permission {
                        event_id,
                        request_id,
                        tool,
                        input,
                        description,
                        blocked_path,
                        resolution,
                        in_flight: false,
                    },
                );
            }
            ChatAgentEvent::PermissionResolved {
                request_id,
                decision,
                by,
            } => {
                let resolved = Resolution {
                    answer: decision,
                    by,
                };
                for item in &mut self.items {
                    if let Item::Permission {
                        request_id: id,
                        resolution,
                        in_flight,
                        ..
                    } = item
                        && *id == request_id
                    {
                        *resolution = Some(resolved.clone());
                        *in_flight = false;
                    }
                }
                self.resolutions.insert(request_id, resolved);
            }
            // The divider a compaction draws comes from the session change that follows it.
            ChatAgentEvent::SessionStarted { .. } | ChatAgentEvent::Compacted { .. } => {}
            ChatAgentEvent::SecretRequested { request_id, ask } => {
                let outcome = self.secret_outcomes.get(&request_id).cloned();
                self.items.insert(
                    at,
                    Item::Secret {
                        event_id,
                        request_id,
                        ask,
                        outcome,
                        in_flight: false,
                    },
                );
            }
            ChatAgentEvent::SecretResolved {
                request_id,
                outcome: ended,
                ..
            } => {
                for item in &mut self.items {
                    if let Item::Secret {
                        request_id: id,
                        outcome,
                        in_flight,
                        ..
                    } = item
                        && *id == request_id
                    {
                        *outcome = Some(ended.clone());
                        *in_flight = false;
                    }
                }
                self.secret_outcomes.insert(request_id, ended);
            }
            ChatAgentEvent::Finished {
                outcome,
                cost_usd,
                turns,
                ..
            } => self.items.insert(
                at,
                Item::Finished {
                    event_id,
                    outcome,
                    cost_usd,
                    turns,
                },
            ),
        }
    }

    /// A child the agent delegated (plan 01a2344c).
    fn push_child(&mut self, event_id: i64, started: ChildStarted) {
        let at = self.items.partition_point(|i| i.event_id() <= event_id);
        self.items.insert(at, Item::Child { event_id, started });
    }

    /// A subagent the agent started itself (OT plan 95d8cd91).
    fn push_subagent(&mut self, event_id: i64, started: SubagentStarted) {
        let at = self.items.partition_point(|i| i.event_id() <= event_id);
        self.items.insert(
            at,
            Item::Subagent {
                event_id,
                started,
                ended: None,
            },
        );
    }

    /// How a subagent ended: its card says so.
    fn end_subagent(&mut self, done: SubagentEnded) {
        for item in &mut self.items {
            if let Item::Subagent { started, ended, .. } = item
                && started.child_chat_id == done.child_chat_id
            {
                *ended = Some(done);
                return;
            }
        }
    }

    /// A delegated chat's request or answer that bubbled up (plan 01a2344c).
    fn push_child_request(&mut self, event_id: i64, request: ChildRequest) {
        let ChildRequest {
            child_chat_id,
            child_title,
            child_turn_id,
            event,
        } = request;
        let secret = matches!(event, ChatAgentEvent::SecretRequested { .. });
        let (request_id, tool, summary) = match event {
            ChatAgentEvent::PermissionRequested {
                request_id,
                tool,
                input,
                description,
                ..
            } => {
                let summary = permission_summary(&tool, &input, description.as_deref(), None);
                (request_id, Some(tool), summary)
            }
            ChatAgentEvent::QuestionAsked {
                request_id,
                questions,
            } => {
                let summary = questions
                    .first()
                    .map(|q| q.question.clone())
                    .unwrap_or_default();
                (request_id, None, summary)
            }
            ChatAgentEvent::PermissionResolved {
                request_id,
                decision,
                by,
            } => {
                let label = permission_outcome(&Resolution {
                    answer: decision,
                    by,
                })
                .label();
                self.settle_child(child_turn_id, request_id, label);
                return;
            }
            ChatAgentEvent::QuestionAnswered {
                request_id,
                answers,
                files,
                by,
            } => {
                let label = question_outcome(&Answered { answers, files, by }).label();
                self.settle_child(child_turn_id, request_id, label);
                return;
            }
            ChatAgentEvent::SecretRequested { request_id, ask } => (request_id, None, ask.name),
            ChatAgentEvent::SecretResolved {
                request_id,
                outcome,
                ..
            } => {
                let label = match outcome {
                    SecretOutcome::Saved { .. } => "Saved",
                    SecretOutcome::Declined { .. } => "Declined",
                    SecretOutcome::Canceled => "Expired",
                };
                self.settle_child(child_turn_id, request_id, label);
                return;
            }
            _ => return,
        };
        let outcome = self
            .child_outcomes
            .get(&(child_turn_id, request_id.clone()))
            .cloned();
        let at = self.items.partition_point(|i| i.event_id() <= event_id);
        self.items.insert(
            at,
            Item::ChildAsk {
                event_id,
                child_chat_id,
                child_title,
                child_turn_id,
                request_id,
                tool,
                secret,
                summary,
                outcome,
                in_flight: false,
            },
        );
    }

    fn settle_child(&mut self, child_turn: ChatTurnId, request: String, label: &str) {
        for item in &mut self.items {
            if let Item::ChildAsk {
                child_turn_id,
                request_id,
                outcome,
                in_flight,
                ..
            } = item
                && *child_turn_id == child_turn
                && *request_id == request
            {
                *outcome = Some(label.to_owned());
                *in_flight = false;
            }
        }
        self.child_outcomes
            .insert((child_turn, request), label.to_owned());
    }

    /// The open child tool prompt no answer is on its way for.
    fn child_askable(&mut self, child_turn: ChatTurnId, request: &str) -> Option<&mut bool> {
        self.items.iter_mut().find_map(|item| match item {
            Item::ChildAsk {
                child_turn_id,
                request_id,
                tool: Some(_),
                outcome: None,
                in_flight,
                ..
            } if *child_turn_id == child_turn && request_id == request && !*in_flight => {
                Some(in_flight)
            }
            _ => None,
        })
    }

    /// The unanswered prompt `request_id` that no answer is on its way for.
    fn askable(&mut self, request_id: &str) -> Option<&mut bool> {
        self.items.iter_mut().find_map(|item| match item {
            Item::Permission {
                request_id: id,
                resolution: None,
                in_flight,
                ..
            } if id == request_id && !*in_flight => Some(in_flight),
            Item::Question {
                request_id: id,
                answer: None,
                in_flight,
                ..
            } if id == request_id && !*in_flight => Some(in_flight),
            _ => None,
        })
    }

    /// The unanswered secret request `request_id` that no answer is on its way for.
    fn askable_secret(&mut self, request_id: &str) -> Option<&mut bool> {
        self.items.iter_mut().find_map(|item| match item {
            Item::Secret {
                request_id: id,
                outcome: None,
                in_flight,
                ..
            } if id == request_id && !*in_flight => Some(in_flight),
            _ => None,
        })
    }

    /// Whether `request_id` is an open question rather than a tool prompt.
    /// The "always allow" scopes the permission request `request_id` offers, narrowest first.
    fn rule_scopes(&self, request_id: &str) -> Vec<RuleSpec> {
        self.items
            .iter()
            .find_map(|item| match item {
                Item::Permission {
                    request_id: id,
                    tool,
                    input,
                    blocked_path,
                    ..
                } if id == request_id => Some(RuleSpec::scopes_for_request(
                    tool,
                    input,
                    blocked_path.as_deref(),
                )),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn is_question(&self, request_id: &str) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, Item::Question { request_id: id, .. } if id == request_id))
    }

    fn finished(&self) -> Option<(&ChatRunOutcome, Option<f64>, Option<u32>)> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Finished {
                outcome,
                cost_usd,
                turns,
                ..
            } => Some((outcome, *cost_usd, *turns)),
            _ => None,
        })
    }
}

/// The conversation's model.
#[derive(Debug)]
pub struct ConversationScreen {
    /// See [`Self::take_finished`].
    finished: Option<ChatTurnId>,
    chat_id: Option<ChatId>,
    chat: Option<Chat>,
    /// A send was refused as archived although the chat row said otherwise.
    archived_seen: bool,
    turns: Vec<TurnState>,
    /// Ids of the events folded in, so replays and overlaps never apply twice.
    applied: HashSet<i64>,
    /// Pass as `before` to load earlier turns; `None` once the first turn is loaded.
    earlier: Option<i64>,
    /// Where the live stream resumes: the newest event id seen.
    cursor: i64,
    generation: u64,
    stream_generation: u64,
    loading: bool,
    loading_earlier: bool,
    loaded: bool,
    stream_up: bool,
    online: bool,
    retrying: bool,
    error: Option<String>,
    /// The daemon has no such chat: its first page came back without one, or `NOT_FOUND`.
    not_found: bool,
    /// The drawer's data as last read or streamed. Kept while offline, so a phone still shows it.
    session: Option<ChatSession>,
    /// Whether pull request activity wakes the thread, as last read; `None` until then.
    wake_on_pr: Option<bool>,
    /// A `chat.setWakeOnPr` is out.
    wake_saving: bool,
    /// A `sessionChanged` arrived on the current stream, so an older `chat.session` answer must
    /// not replace it.
    session_streamed: bool,
    clock: Clock,
    /// This machine's home folder, which paths in the drawer abbreviate to `~`.
    home: Option<String>,
    /// A [`Effect::TickChat`] is out.
    ticking: bool,
    /// Showing a conversation restored from the offline cache; the first load replaces it.
    from_cache: bool,
    /// The MCP Apps the thread's tool calls show, and its surfaces' links.
    apps: apps::Apps,
    /// The sent images asked for (plan b8f7f54e): `None` while fetching, then whether they are in
    /// the image cache.
    images: HashMap<AttachmentId, Option<bool>>,
    /// The kept HTML of visuals whose local images ot-mcp inlined (plan 01a2344c), by the id a
    /// `show_visual` result names: `None` while fetching or when it could not be fetched.
    visuals: HashMap<String, Option<String>>,
    /// The chat's agent sessions, oldest first: from `chat.turns`, then the stream.
    agent_sessions: Vec<AgentSession>,
    /// A session command is on its way to the daemon.
    session_command: Option<SessionCommand>,
    /// The chats this chat's agent delegated, as last read (plan 01a2344c).
    children: Vec<ChatChild>,
    /// A child was delegated or asked something since `children` was read: read them again.
    children_stale: bool,
    /// The chat's linked issues, as last read.
    issue_links: Vec<ChatIssueLink>,
    /// The recordings the retention setting deleted, as last read.
    removed_captures: Vec<String>,
    /// The changes panel, the rewind picker and the thread's repositories (OT plan a2a61f62).
    changes: ChatChangesModel,
    rewind: RewindModel,
    /// How many turns the last edit hid, while it can be undone.
    undo_edit: Option<u32>,
    goal: Option<ChatGoal>,
    /// The goal strip shows all of the criteria.
    goal_open: bool,
    /// A pause, resume or clear is on its way.
    goal_busy: bool,
    /// An undo is on its way.
    undoing: bool,
    /// Turns were hidden or brought back: read the thread again.
    history_stale: bool,
    /// Open the Changes view when a turn that edited files finishes (a device pref).
    auto_open_changes: bool,
    attach_visual: AttachVisualModel,
    continue_on: ContinueOnModel,
    /// The local time zone, seconds east of UTC, for the times drawn in the thread.
    utc_offset_secs: i32,
    thread_repositories: ThreadRepositories,
    /// Repositories whose create command is approved since the warning, and ones the user said
    /// "Not now" to: no prompt for them.
    approved: HashSet<RepositoryId>,
    dismissed: HashSet<RepositoryId>,
    /// The activity groups the user opened, by id (closed by default), the steps opened inside
    /// them as (group id, step id), and the resolved cards opened. View state: kept while the
    /// thread streams.
    open_groups: HashSet<String>,
    open_steps: HashSet<(String, String)>,
    /// The filter picked on an open activity line, by group id (All when none).
    activity_filters: HashMap<String, ActivityFilter>,
    open_cards: HashSet<String>,
    /// How much of each turn's work shows, and the turns opened in full despite it.
    visibility: ActivityVisibility,
    revealed_turns: HashSet<String>,
    /// The find bar, while one is open (plan 01a29e9f).
    find: find::ThreadFind,
    /// What the thread's live region says.
    announcer: Announcer,
    /// The newest ask of an MCP App already queued, and the error already said.
    announced_ask: u64,
    announced_error: Option<String>,
    /// The project actions run from the composer's `/` menu while the thread was open, oldest
    /// first: lines in the transcript.
    action_runs: Vec<ActionRunNote>,
    /// What "Allow on every run of <automation>" offers on each pending shell request of a
    /// automation chat, by turn and request: `None` while read, or when nothing is offered.
    automation_offers: HashMap<(ChatTurnId, String), Option<AutomationGrantOffer>>,
    /// What "Always allow in this repository" offers on each pending request, by turn and
    /// request: `None` while read, or when nothing is offered.
    repository_offers: HashMap<(ChatTurnId, String), Option<RepositoryGrantOffer>>,
    /// The hooks each pending `git push` prompt would run; empty while the daemon is asked.
    push_hooks: HashMap<(ChatTurnId, String), Vec<PushConfirmation>>,
    /// The requests allowed on every run of an automation from here, for their answered line.
    automation_grants: HashMap<(ChatTurnId, String), AutomationGrantedView>,
    /// Why the last answer to an open secret request was not taken. Never what was typed.
    secret_problems: HashMap<(ChatTurnId, String), String>,
}

/// The thread's "Wake on PR activity" switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeOnPrView {
    pub label: String,
    pub description: String,
    pub on: bool,
    pub can_toggle: bool,
    /// Why it cannot be changed now.
    pub disabled_reason: Option<String>,
}

/// The strip above the composer while the thread has a goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalView {
    /// "Goal · turn 2 of 20".
    pub title: String,
    pub criteria: String,
    /// Why it stopped.
    pub reason: Option<String>,
    /// All of the criteria, not one line of it.
    pub open: bool,
    pub tone: Tone,
    /// Pause or Resume, when either applies.
    pub toggle: Option<GoalAction>,
    pub toggle_label: String,
    pub clear_label: String,
    pub enabled: bool,
}

/// The line after the thread once Edit from here has hidden turns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditUndoView {
    /// "3 turns hidden".
    pub label: String,
    pub action_label: String,
    pub enabled: bool,
}

/// A project action run from the composer, for the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ActionRunNote {
    /// The newest turn shown when it ran: the line goes below it.
    after_turn: Option<String>,
    name: String,
    command: String,
    at_ms: i64,
}

/// A project action run from the composer's `/` menu, as one line of the transcript: "Ran
/// git-status", its command, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRunNoteView {
    /// Draw it below this turn; `None` is above the first.
    pub after_turn_id: Option<String>,
    /// "Ran Git status".
    pub label: String,
    /// The command's first line.
    pub command: String,
    /// "11:40 AM".
    pub time_label: String,
}

/// Put `session` in its place by `seq`, replacing an older copy.
fn upsert_session(sessions: &mut Vec<AgentSession>, session: AgentSession) {
    match sessions.binary_search_by_key(&session.seq, |s| s.seq) {
        Ok(at) => sessions[at] = session,
        Err(at) => sessions.insert(at, session),
    }
}

fn upsert_by_seq(turns: &mut Vec<TurnState>, turn: ChatTurn) {
    if let Some(existing) = turns.iter_mut().find(|t| t.turn.id == turn.id) {
        if turn.status.is_settled() {
            existing.partial = None;
        }
        existing.turn = turn;
        return;
    }
    let at = turns.partition_point(|t| t.turn.seq <= turn.seq);
    turns.insert(at, TurnState::new(turn));
}

impl ConversationScreen {
    /// A conversation with chat `chat_id`, or a chat not started yet (`None`). `known` is the
    /// chat's sidebar row, when it is on hand.
    #[must_use]
    pub fn new(chat_id: Option<ChatId>, known: Option<&ChatListItem>) -> Self {
        Self {
            chat_id,
            chat: known.map(|item| item.chat.clone()),
            archived_seen: false,
            turns: Vec::new(),
            applied: HashSet::new(),
            earlier: None,
            cursor: 0,
            generation: 0,
            stream_generation: 0,
            loading: false,
            loading_earlier: false,
            loaded: chat_id.is_none(),
            stream_up: false,
            online: false,
            retrying: false,
            error: None,
            not_found: false,
            session: None,
            wake_on_pr: None,
            wake_saving: false,
            session_streamed: false,
            clock: Clock::system(),
            home: None,
            ticking: false,
            from_cache: false,
            apps: apps::Apps::default(),
            images: HashMap::new(),
            visuals: HashMap::new(),
            agent_sessions: Vec::new(),
            session_command: None,
            children: Vec::new(),
            children_stale: false,
            issue_links: Vec::new(),
            removed_captures: Vec::new(),
            changes: ChatChangesModel::new(chat_id),
            rewind: RewindModel::new(chat_id),
            undo_edit: None,
            goal: None,
            goal_open: false,
            finished: None,
            goal_busy: false,
            undoing: false,
            history_stale: false,
            auto_open_changes: false,
            attach_visual: AttachVisualModel::new(
                chat_id,
                known
                    .and_then(|item| item.detail.place.as_ref())
                    .and_then(|place| place.project.clone()),
            ),
            continue_on: ContinueOnModel::new(chat_id),
            utc_offset_secs: 0,
            thread_repositories: ThreadRepositories::new(chat_id),
            approved: HashSet::new(),
            dismissed: HashSet::new(),
            open_groups: HashSet::new(),
            activity_filters: HashMap::new(),
            open_steps: HashSet::new(),
            open_cards: HashSet::new(),
            visibility: ActivityVisibility::default(),
            revealed_turns: HashSet::new(),
            find: find::ThreadFind::default(),
            announcer: Announcer::default(),
            announced_ask: 0,
            announced_error: None,
            action_runs: Vec::new(),
            automation_offers: HashMap::new(),
            repository_offers: HashMap::new(),
            push_hooks: HashMap::new(),
            automation_grants: HashMap::new(),
            secret_problems: HashMap::new(),
        }
    }

    /// Show as much of each turn's work as `visibility` says. A new choice closes the turns
    /// opened under the last one.
    pub fn set_visibility(&mut self, visibility: ActivityVisibility) {
        if self.visibility != visibility {
            self.visibility = visibility;
            self.revealed_turns.clear();
        }
    }

    /// Draw diffs as `options` say. Hiding whitespace reads the changes again.
    pub fn set_diff_options(&mut self, options: crate::diff_options::DiffOptions) -> Vec<Effect> {
        self.changes.set_options(options)
    }

    /// The Files view lists gitignored files too (the device's choice).
    pub fn set_files_show_ignored(&mut self, show: bool) -> Vec<Effect> {
        self.changes.set_show_ignored(show)
    }

    /// Open the Changes view when a turn that edited files finishes (the device's choice).
    pub fn set_auto_open_changes(&mut self, on: bool) {
        self.auto_open_changes = on;
    }

    /// Tell a screen reader as much of what happens from now on as `level` says.
    pub fn set_announcement_level(&mut self, level: AnnouncementLevel) {
        self.announcer.level = level;
    }

    /// A project action ran from the composer (`name`, its command's first line): note it in the
    /// transcript, below the newest turn.
    pub fn record_action_run(&mut self, name: String, command: String) {
        let after_turn = self
            .turns
            .iter()
            .rev()
            .find(|t| !t.is_waiting())
            .map(|t| t.turn.id.to_string());
        self.action_runs.push(ActionRunNote {
            after_turn,
            name,
            command,
            at_ms: self.clock.now_ms(),
        });
    }

    /// Show `snapshot`, from the offline cache, until the first load replaces it.
    pub(crate) fn restore(&mut self, snapshot: ConversationSnapshot) {
        if self.chat_id != Some(snapshot.chat.id) {
            return;
        }
        // The sidebar's row, when there is one, is at least as new.
        self.chat.get_or_insert(snapshot.chat);
        for turn in snapshot.turns {
            upsert_by_seq(&mut self.turns, turn.turn);
            for event in &turn.events {
                self.apply_event(event);
            }
        }
        self.earlier = snapshot.earlier;
        self.cursor = snapshot.cursor;
        self.session = snapshot.session;
        self.agent_sessions = snapshot.agent_sessions;
        self.from_cache = true;
    }

    /// What the offline cache keeps of this conversation: none for a chat not started yet or
    /// not loaded. Only the newest [`CACHED_TURNS`] turns are kept.
    pub(crate) fn snapshot(&self) -> Option<ConversationSnapshot> {
        let chat = self.chat.clone()?;
        if !self.loaded && !self.from_cache {
            return None;
        }
        let skip = self.turns.len().saturating_sub(CACHED_TURNS);
        let kept = &self.turns[skip..];
        let earlier = if skip > 0 {
            kept.first().map(|t| t.turn.seq)
        } else {
            self.earlier
        };
        Some(ConversationSnapshot {
            chat,
            turns: kept
                .iter()
                .map(|t| ChatTurnEvents {
                    turn: t.turn.clone(),
                    events: t.events.clone(),
                })
                .collect(),
            earlier,
            cursor: self.cursor,
            session: self.session.clone(),
            agent_sessions: self.agent_sessions.clone(),
        })
    }

    /// Where the drawer reads "now" (running times) and the home folder (paths) from.
    #[must_use]
    pub fn with_drawer_context(mut self, clock: Clock, home: Option<String>) -> Self {
        self.clock = clock;
        self.home = home;
        self
    }

    /// The local time zone as seconds east of UTC, for the times in the thread.
    #[must_use]
    pub const fn with_utc_offset(mut self, seconds: i32) -> Self {
        self.utc_offset_secs = seconds;
        self
    }

    /// The zone changed.
    pub const fn set_utc_offset(&mut self, seconds: i32) {
        self.utc_offset_secs = seconds;
    }

    /// The chat's session as last read, as the drawer shows it.
    #[must_use]
    pub const fn session(&self) -> Option<&ChatSession> {
        self.session.as_ref()
    }

    /// The home folder drawers abbreviate to `~`.
    #[must_use]
    pub fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// Number this conversation's loads and streams from `epoch << 24`, so an answer for an
    /// earlier conversation of the app can never match this one's.
    #[must_use]
    pub const fn with_epoch(mut self, epoch: u64) -> Self {
        self.generation = epoch << 24;
        self.stream_generation = epoch << 24;
        self
    }

    /// The daemon has no such chat (it was deleted).
    pub(crate) const fn is_not_found(&self) -> bool {
        self.not_found
    }

    /// Whether a message can be written here: not in an archived thread (its composer is the
    /// archived bar), nor in one that is gone or could not be read.
    pub(crate) fn has_composer(&self) -> bool {
        let unread = self.chat_id.is_some() && self.chat.is_none() && self.error.is_some();
        !self.not_found && !unread && !self.archived()
    }

    #[must_use]
    pub const fn chat_id(&self) -> Option<ChatId> {
        self.chat_id
    }

    /// The chat's row as last read, with the settings of its last turn.
    #[must_use]
    pub const fn chat(&self) -> Option<&Chat> {
        self.chat.as_ref()
    }

    /// Edit from here is waiting to be confirmed.
    pub(crate) fn confirms_edit(&self) -> bool {
        self.rewind.confirms_edit()
    }

    /// A turn is running or about to: sends from the composer will queue.
    #[must_use]
    pub fn has_open_turn(&self) -> bool {
        self.turns.iter().any(TurnState::is_open)
    }

    /// A turn is running that a message could be steered into: not while it waits on the user.
    #[must_use]
    pub(crate) fn takes_follow_up(&self) -> bool {
        // Open, not only `Running`: a turn as `chat.send` answered it still reads `Queued`,
        // with its job, while it runs.
        self.has_open_turn() && !self.turns.iter().any(TurnState::has_pending_request)
    }

    /// Why `turn`, waiting in the queue, cannot be steered into the running turn now.
    fn steer_blocker(&self, turn: &ChatTurn, composer: &ComposerView) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if let Some(why) = &composer.steer_refusal {
            Some(why.clone())
        } else if turn.steering {
            Some("Already on its way into this turn".to_owned())
        } else if turn.app_sent || turn.kind != ChatTurnKind::Prompt {
            Some("Only a message you wrote can be steered".to_owned())
        } else if self.turns.iter().any(TurnState::has_pending_request) {
            Some("Answer the request above first".to_owned())
        } else if !self.takes_follow_up() {
            Some("No turn is running to steer".to_owned())
        } else {
            None
        }
    }

    /// A thread that exists but has no turn yet, as a triage's is before it is sent.
    pub(crate) fn nothing_said(&self) -> bool {
        self.chat_id.is_some() && self.loaded && self.turns.is_empty() && self.earlier.is_none()
    }

    /// The user's prompts in this thread, for recalling them in the composer (plan 01a29437).
    pub(crate) fn recall_source(&self) -> RecallSource {
        if !self.loaded {
            return RecallSource::Loading;
        }
        if self.turns.is_empty() && self.earlier.is_none() {
            return RecallSource::Recent;
        }
        let sent = self.turns.iter().rev().flat_map(|t| {
            let steered = t.items.iter().rev().filter_map(|item| match item {
                Item::Steered { text, .. } => Some(text.as_str()),
                _ => None,
            });
            let turn = &t.turn;
            let own = (!turn.app_sent && turn.kind == ChatTurnKind::Prompt)
                .then_some(turn.prompt.as_str());
            steered.chain(own)
        });
        RecallSource::Thread {
            prompts: without_repeats(sent),
            has_earlier: self.earlier.is_some(),
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.loading_earlier = false;
            self.stream_up = false;
            self.retrying = false;
        }
        self.changes.set_online(online);
        self.rewind.set_online(online);
        self.attach_visual.set_online(online);
        self.continue_on.set_online(online);
        self.thread_repositories.set_online(online);
    }

    /// The turns running or about to.
    pub(crate) fn open_turn_ids(&self) -> Vec<ChatTurnId> {
        self.turns
            .iter()
            .filter(|t| t.is_open())
            .map(|t| t.turn.id)
            .collect()
    }

    /// Whether any of `turns` has ended (settled) by now.
    /// The newest of `turns` that completed having written files through edit steps.
    fn settled_edit_turn(&self, turns: &[ChatTurnId]) -> Option<ChatTurnId> {
        self.turns
            .iter()
            .rev()
            .filter(|t| {
                turns.contains(&t.turn.id)
                    && t.turn.status == TurnStatus::Completed
                    && t.turn.kind == ChatTurnKind::Prompt
            })
            .find(|t| {
                t.items.iter().any(|item| {
                    matches!(item, Item::Tool { name, input, .. }
                        if ToolCategory::of_tool(name) == ToolCategory::Edit
                            && !step_diff::edited_paths(input).is_empty())
                })
            })
            .map(|t| t.turn.id)
    }

    pub(crate) fn any_settled(&self, turns: &[ChatTurnId]) -> bool {
        self.turns
            .iter()
            .any(|t| turns.contains(&t.turn.id) && t.turn.status.is_settled())
    }

    fn open_turn(&self) -> Option<&TurnState> {
        self.turns.iter().rev().find(|t| t.is_open())
    }

    fn waiting(&self, turn_id: ChatTurnId) -> bool {
        self.turns
            .iter()
            .any(|t| t.turn.id == turn_id && t.is_waiting())
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id else {
            return vec![Effect::UnsubscribeChat];
        };
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        self.loading_earlier = false;
        vec![Effect::LoadConversation {
            chat_id,
            before: None,
            generation: self.generation,
        }]
    }

    fn subscribe(&mut self, delay: Duration) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        self.stream_generation += 1;
        self.stream_up = false;
        self.session_streamed = false;
        vec![Effect::SubscribeChat {
            chat_id,
            since: Some(self.cursor),
            generation: self.stream_generation,
            delay,
        }]
    }

    /// Fold `event` in; false when it was folded in before.
    fn apply_event(&mut self, event: &ChatEvent) -> bool {
        if !self.applied.insert(event.id) {
            return false;
        }
        if let Some(turn) = event
            .turn_id
            .and_then(|id| self.turns.iter_mut().find(|t| t.turn.id == id))
        {
            turn.times.insert(event.id, event.at.0);
        }
        match event.kind.as_str() {
            "turnAdded" | "turnUpdated" => {
                if let Some(turn) = event
                    .payload
                    .get("turn")
                    .and_then(|t| serde_json::from_value::<ChatTurn>(t.clone()).ok())
                {
                    // A send makes the last edit final.
                    if event.kind == "turnAdded" && turn.kind == ChatTurnKind::Prompt {
                        self.undo_edit = None;
                    }
                    upsert_by_seq(&mut self.turns, turn);
                }
            }
            "historyChanged" => self.history_stale = true,
            "goalChanged" => {
                if let Some(goal) = event.payload.get("goal")
                    && let Ok(goal) = serde_json::from_value::<Option<ChatGoal>>(goal.clone())
                {
                    self.goal = goal;
                }
            }
            "agentSessionStarted" => {
                // And so does a new session.
                self.undo_edit = None;
                for key in ["ended", "started"] {
                    if let Some(session) = event
                        .payload
                        .get(key)
                        .and_then(|s| serde_json::from_value::<AgentSession>(s.clone()).ok())
                    {
                        upsert_session(&mut self.agent_sessions, session);
                    }
                }
            }
            CHILD_STARTED_EVENT => {
                self.children_stale = true;
                if let (Ok(started), Some(turn_id)) = (
                    serde_json::from_value::<ChildStarted>(event.payload.clone()),
                    event.turn_id,
                ) && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    turn.push_child(event.id, started);
                }
            }
            SUBAGENT_STARTED_EVENT => {
                if let (Ok(started), Some(turn_id)) = (
                    serde_json::from_value::<SubagentStarted>(event.payload.clone()),
                    event.turn_id,
                ) && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    turn.push_subagent(event.id, started);
                }
            }
            SUBAGENT_ENDED_EVENT => {
                if let (Ok(done), Some(turn_id)) = (
                    serde_json::from_value::<SubagentEnded>(event.payload.clone()),
                    event.turn_id,
                ) && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    turn.end_subagent(done);
                }
            }
            CHILD_REQUEST_EVENT => {
                self.children_stale = true;
                if let (Ok(request), Some(turn_id)) = (
                    serde_json::from_value::<ChildRequest>(event.payload.clone()),
                    event.turn_id,
                ) && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    turn.push_child_request(event.id, request);
                }
            }
            "turnRemoved" => {
                if let Some(id) = event
                    .payload
                    .get("turnId")
                    .and_then(|id| serde_json::from_value::<ChatTurnId>(id.clone()).ok())
                {
                    self.turns.retain(|t| t.turn.id != id);
                }
            }
            kind => {
                let mut payload = event.payload.clone();
                if let Value::Object(map) = &mut payload {
                    map.entry("kind")
                        .or_insert_with(|| Value::String(kind.to_owned()));
                }
                let (Ok(agent), Some(turn_id)) = (
                    serde_json::from_value::<ChatAgentEvent>(payload),
                    event.turn_id,
                ) else {
                    return true;
                };
                // The open session takes the id the CLI reported, as the daemon records it.
                if let ChatAgentEvent::SessionStarted { session_id, .. } = &agent {
                    match self.agent_sessions.last_mut() {
                        Some(open) if open.ended_at.is_none() => {
                            open.session_id = Some(session_id.clone());
                        }
                        Some(_) => {}
                        None => {
                            if let Some(chat_id) = self.chat_id {
                                self.agent_sessions.push(AgentSession {
                                    chat_id,
                                    seq: 1,
                                    session_id: Some(session_id.clone()),
                                    after_turn_seq: 0,
                                    started_at: event.at,
                                    ended_at: None,
                                    end_reason: None,
                                    summary: None,
                                    compact_turn_seq: None,
                                    driver: String::new(),
                                });
                            }
                        }
                    }
                }
                if let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id) {
                    turn.push(event.id, event.at.0, agent);
                    let at = turn.events.partition_point(|e| e.id < event.id);
                    turn.events.insert(at, event.clone());
                }
            }
        }
        true
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        let open_before = self.open_turn_ids();
        let reads_again = matches!(event, Event::Opened | Event::Refresh);
        let mut effects = self.apply(event);
        self.note_finished(&open_before);
        effects.extend(self.resolve_apps());
        effects.extend(self.load_images());
        effects.extend(self.load_automation_offers());
        effects.extend(self.load_repository_offers());
        effects.extend(self.load_push_hooks());
        effects.extend(self.load_visuals());
        effects.extend(self.update_repositories(&open_before, reads_again));
        effects.extend(self.announce());
        effects.extend(self.find_after_update());
        effects
    }

    /// Remember that the thread's latest turn completed just now, when it was one that was open.
    fn note_finished(&mut self, open_before: &[ChatTurnId]) {
        if let Some(last) = self.turns.last()
            && last.turn.status == TurnStatus::Completed
            && last.turn.kind == ChatTurnKind::Prompt
            && open_before.contains(&last.turn.id)
            && !self.has_open_turn()
        {
            self.finished = Some(last.turn.id);
        }
    }

    /// The turn that completed since this was last asked, for suggesting what to send next.
    pub(crate) fn take_finished(&mut self) -> Option<ChatTurnId> {
        self.finished.take()
    }

    pub(crate) fn latest_turn_id(&self) -> Option<ChatTurnId> {
        self.turns.last().map(|t| t.turn.id)
    }

    /// Keep the changes panel, the rewind picker and the thread's repositories in step: bind them
    /// to the chat once it exists, read the changes when the conversation opens or a turn ends, and
    /// read the thread again after a rewind.
    fn update_repositories(
        &mut self,
        open_before: &[ChatTurnId],
        reads_again: bool,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(chat_id) = self.chat_id {
            self.changes.set_chat(chat_id);
            self.rewind.set_chat(chat_id);
            self.attach_visual.set_chat(chat_id);
            self.continue_on.set_chat(chat_id);
            self.thread_repositories.set_chat(chat_id);
        }
        if reads_again {
            effects.extend(self.changes.update(chat_changes::Event::Opened));
            if let Some(chat_id) = self.chat_id.filter(|_| self.online) {
                effects.push(Effect::LoadContinuation { chat_id });
            }
        } else if !open_before.is_empty() && self.any_settled(open_before) {
            effects.extend(self.changes.update(chat_changes::Event::TurnSettled));
            if self.auto_open_changes
                && let Some(turn_id) = self.settled_edit_turn(open_before)
            {
                effects.extend(self.changes.auto_open_turn(turn_id.to_string()));
            }
        }
        let moved = self.rewind.take_applied();
        let edited = self.rewind.take_edited();
        if edited || std::mem::take(&mut self.history_stale) {
            // Turns went or came back: the answer replaces what is here.
            self.from_cache = true;
            effects.extend(self.load());
        } else if moved {
            // The marker turn is new.
            effects.extend(self.load());
        }
        if moved {
            // The repositories moved.
            effects.extend(self.changes.update(chat_changes::Event::TurnSettled));
        }
        effects
    }

    /// Ask for the images of the turns that sent some, once each (plan b8f7f54e).
    fn load_images(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = Vec::new();
        // A text file has no thumbnail to fetch.
        let answered = self
            .turns
            .iter()
            .flat_map(|t| &t.items)
            .filter_map(|item| match item {
                Item::Question {
                    answer: Some(answer),
                    ..
                } => answer.files.as_ref(),
                _ => None,
            })
            .flat_map(|files| files.values().flatten());
        let steered = self
            .turns
            .iter()
            .flat_map(|t| &t.items)
            .filter_map(|item| match item {
                Item::Steered { attachments, .. } => Some(attachments),
                _ => None,
            })
            .flatten();
        for attachment in self
            .turns
            .iter()
            .flat_map(|t| &t.turn.attachments)
            .chain(answered)
            .chain(steered)
            .filter(|a| a.mime.is_image())
        {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.images.entry(attachment.id)
            {
                entry.insert(None);
                effects.push(Effect::LoadAttachment { id: attachment.id });
            }
        }
        effects
    }

    /// Read what "Allow on every run of <automation>" offers on each pending shell request of a
    /// running turn, once each, in a chat an automation made (plan 01a2804e). The daemon says whether
    /// the turn is the automation's own (Q7).
    fn load_automation_offers(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        if self
            .chat
            .as_ref()
            .is_none_or(|chat| chat.automation_id.is_none())
        {
            return Vec::new();
        }
        let mut effects = Vec::new();
        for state in self
            .turns
            .iter()
            .filter(|t| t.turn.status == TurnStatus::Running)
        {
            for item in &state.items {
                let Item::Permission {
                    request_id,
                    tool,
                    resolution: None,
                    ..
                } = item
                else {
                    continue;
                };
                if tool != "Bash" {
                    continue;
                }
                if let std::collections::hash_map::Entry::Vacant(entry) = self
                    .automation_offers
                    .entry((state.turn.id, request_id.clone()))
                {
                    entry.insert(None);
                    effects.push(Effect::LoadAutomationOffer {
                        chat_id,
                        turn_id: state.turn.id,
                        request_id: request_id.clone(),
                    });
                }
            }
        }
        effects
    }

    /// The automation offer read for `request_id` of `turn_id`, if any.
    fn automation_offer(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
    ) -> Option<&AutomationGrantOffer> {
        self.automation_offers
            .get(&(turn_id, request_id.to_owned()))
            .and_then(Option::as_ref)
    }

    /// Read what "Always allow in this repository" offers on each pending request of a running
    /// turn, once each (plan 01a29438). The daemon says which repository it is in, if any.
    fn load_repository_offers(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for state in self
            .turns
            .iter()
            .filter(|t| t.turn.status == TurnStatus::Running)
        {
            for item in &state.items {
                let Item::Permission {
                    request_id,
                    resolution: None,
                    ..
                } = item
                else {
                    continue;
                };
                if let std::collections::hash_map::Entry::Vacant(entry) = self
                    .repository_offers
                    .entry((state.turn.id, request_id.clone()))
                {
                    entry.insert(None);
                    effects.push(Effect::LoadRepositoryOffer {
                        chat_id,
                        turn_id: state.turn.id,
                        request_id: request_id.clone(),
                    });
                }
            }
        }
        effects
    }

    /// Read the hooks each pending `git push` prompt of a running turn would run, once each
    /// (plan 01a29438).
    fn load_push_hooks(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for state in self
            .turns
            .iter()
            .filter(|t| t.turn.status == TurnStatus::Running)
        {
            for item in &state.items {
                let Item::Permission {
                    request_id,
                    tool,
                    input,
                    resolution: None,
                    ..
                } = item
                else {
                    continue;
                };
                if asks_to_push(tool, input)
                    && let std::collections::hash_map::Entry::Vacant(entry) =
                        self.push_hooks.entry((state.turn.id, request_id.clone()))
                {
                    entry.insert(Vec::new());
                    effects.push(Effect::LoadPushHooks {
                        chat_id,
                        turn_id: state.turn.id,
                        request_id: request_id.clone(),
                    });
                }
            }
        }
        effects
    }

    /// The repository offer read for `request_id` of `turn_id`, if any.
    fn repository_offer(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
    ) -> Option<&RepositoryGrantOffer> {
        self.repository_offers
            .get(&(turn_id, request_id.to_owned()))
            .and_then(Option::as_ref)
    }

    /// Ask for the kept HTML of the visuals whose result names some, once each (plan 01a2344c).
    fn load_visuals(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = Vec::new();
        for state in &self.turns {
            for item in &state.items {
                if let Some(id) = kept_visual(item)
                    && !self.visuals.contains_key(id)
                {
                    self.visuals.insert(id.to_owned(), None);
                    effects.push(Effect::LoadVisual { id: id.to_owned() });
                }
            }
        }
        effects
    }

    /// Resolve the apps of the finished MCP tool calls not asked about yet (plan 01a2344c).
    fn resolve_apps(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online && self.loaded) else {
            return Vec::new();
        };
        let calls: Vec<(ChatTurnId, String)> = self
            .turns
            .iter()
            .flat_map(|state| {
                state.items.iter().filter_map(|item| match item {
                    Item::Tool {
                        call_id,
                        name,
                        result: Some(result),
                        ..
                    } if !result.is_error
                        && mcp_tool_parts(name).is_some()
                        && !is_visual_tool(name) =>
                    {
                        Some((state.turn.id, call_id.clone()))
                    }
                    _ => None,
                })
            })
            .collect();
        self.apps.resolve_new(chat_id, self.generation, calls)
    }

    /// The tool call `call_id`: whether it is a visual, its input and its result (text, error).
    fn call(&self, call_id: &str) -> Option<OwnedCall> {
        self.turns.iter().find_map(|state| {
            state.items.iter().find_map(|item| match item {
                Item::Tool {
                    call_id: id,
                    name,
                    input,
                    result,
                    ..
                } if id == call_id => Some(OwnedCall {
                    turn_id: state.turn.id,
                    visual: is_visual_tool(name),
                    input: input.clone(),
                    result: result.as_ref().map(|r| (r.output.clone(), r.is_error)),
                }),
                _ => None,
            })
        })
    }

    /// The review's line comment, for a chip on the composer; see
    /// [`ChatChangesModel::take_comment`].
    pub(crate) fn take_review_comment(&mut self) -> Option<ReviewNote> {
        self.changes.take_comment()
    }

    /// The Files view's picked lines, for a comment or quote chip.
    pub(crate) fn take_file_note(
        &mut self,
        comment: bool,
    ) -> Option<crate::chat_files::FileSelection> {
        self.changes.take_file_note(comment)
    }

    /// The prompt of the turn with this id, as sent.
    pub(crate) fn turn_prompt(&self, turn_id: &str) -> Option<&str> {
        let id = turn_id.parse::<ot_client::domain::ChatTurnId>().ok()?;
        self.turns
            .iter()
            .find(|state| state.turn.id == id)
            .map(|state| state.turn.prompt.as_str())
    }

    /// Show the chat when the Changes view fills the thread: something was added to the message.
    pub(crate) fn show_chat(&mut self) {
        self.changes.show_chat();
    }

    /// What the thread shows under its header (the app remembers it per thread).
    pub(crate) const fn changes_pane(&self) -> chat_changes::ThreadPane {
        self.changes.pane()
    }

    /// Show what the thread showed when it was left.
    pub(crate) const fn restore_changes_pane(&mut self, pane: chat_changes::ThreadPane) {
        self.changes.restore_pane(pane);
    }

    /// Whether an answer addressed to `chat_id` is for this conversation's chat.
    fn is_mine(&self, chat_id: Option<ChatId>) -> bool {
        chat_id.is_none_or(|id| Some(id) == self.chat_id)
    }

    fn apply(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::VisualLoaded { id, html } => {
                if let Some(slot) = self.visuals.get_mut(&id) {
                    *slot = html;
                }
                Vec::new()
            }
            Event::AttachmentLoaded { id, loaded } => {
                if self.images.contains_key(&id) {
                    self.images.insert(id, Some(loaded));
                }
                Vec::new()
            }
            Event::Changes { chat_id, event } => {
                if self.is_mine(chat_id) {
                    self.changes.set_turn_running(self.has_open_turn());
                    self.changes.update(event)
                } else {
                    Vec::new()
                }
            }
            Event::UndoEditTapped => {
                match self
                    .chat_id
                    .filter(|_| self.online && !self.undoing && self.undo_edit.is_some())
                {
                    Some(chat_id) => {
                        self.undoing = true;
                        vec![Effect::UndoEdit { chat_id }]
                    }
                    None => Vec::new(),
                }
            }
            Event::UndoEditDone { chat_id, outcome } => {
                if self.chat_id != Some(chat_id) {
                    return Vec::new();
                }
                self.undoing = false;
                match outcome {
                    Ok(()) => {
                        self.history_stale = true;
                        Vec::new()
                    }
                    Err(failure) => Toast::action_failed("Could not undo", &failure),
                }
            }
            Event::Rewind { chat_id, event } => {
                if self.is_mine(chat_id) {
                    self.rewind.update(event)
                } else {
                    Vec::new()
                }
            }
            Event::AttachVisual { chat_id, event } => {
                if self.is_mine(chat_id) {
                    self.attach_visual.update(event)
                } else {
                    Vec::new()
                }
            }
            Event::ContinueOn { chat_id, event } => {
                if self.is_mine(chat_id) {
                    let idle = self.can_continue_on_now();
                    self.continue_on.update(event, idle)
                } else {
                    Vec::new()
                }
            }
            Event::ThreadRepositories { chat_id, event } => {
                if !self.is_mine(chat_id) {
                    return Vec::new();
                }
                let effects = self
                    .thread_repositories
                    .update(event.clone(), self.chat.as_ref());
                match event {
                    thread_repositories::Event::Added {
                        outcome: Ok(chat), ..
                    }
                    | thread_repositories::Event::PendingRemoved {
                        outcome: Ok(chat), ..
                    } => self.chat = Some(chat),
                    _ => {}
                }
                effects
            }
            Event::ToggleActivityGroup { group_id } => {
                if !self.open_groups.remove(&group_id) {
                    self.open_groups.insert(group_id);
                }
                Vec::new()
            }
            Event::ToggleActivityStep { group_id, step_id } => {
                // One step is open at a time in a group: opening one closes the others.
                let key = (group_id, step_id);
                if !self.open_steps.remove(&key) {
                    self.open_steps.retain(|(group, _)| *group != key.0);
                    self.open_steps.insert(key);
                }
                Vec::new()
            }
            Event::SetActivityFilter { group_id, filter } => {
                if filter == ActivityFilter::All {
                    self.activity_filters.remove(&group_id);
                } else {
                    self.activity_filters.insert(group_id, filter);
                }
                Vec::new()
            }
            Event::ShowActivityFailures { group_id } => {
                self.open_groups.insert(group_id.clone());
                self.activity_filters
                    .insert(group_id.clone(), ActivityFilter::Failed);
                let first_failed = self
                    .turns
                    .iter()
                    .flat_map(|state| self.turn_view(state).items)
                    .find_map(|item| match item {
                        TurnItemView::Activity { group } if group.id == group_id => group
                            .steps
                            .into_iter()
                            .find(|s| s.tone == Tone::Danger)
                            .map(|s| s.id),
                        _ => None,
                    });
                if let Some(step_id) = first_failed {
                    self.open_steps.retain(|(group, _)| *group != group_id);
                    self.open_steps.insert((group_id, step_id));
                }
                Vec::new()
            }
            Event::ToggleAllActivityGroups => {
                let ids = self.group_ids();
                if ids.iter().all(|id| self.open_groups.contains(id)) {
                    for id in &ids {
                        self.open_groups.remove(id);
                    }
                } else {
                    self.open_groups.extend(ids);
                }
                Vec::new()
            }
            Event::ToggleHiddenSteps { turn_id } => {
                self.toggle_hidden_steps(turn_id);
                Vec::new()
            }
            Event::Find(event) => self.find_update(event),
            Event::ToggleResolvedCard { card_id } => {
                if !self.open_cards.remove(&card_id) {
                    self.open_cards.insert(card_id);
                }
                Vec::new()
            }
            Event::DismissWorktreePrompt { repository_id } => {
                self.dismissed.insert(repository_id);
                Vec::new()
            }
            Event::WorktreeApprovalChanged {
                repository_id,
                approved,
            } => {
                if approved {
                    self.approved.insert(repository_id);
                } else {
                    self.approved.remove(&repository_id);
                    self.dismissed.remove(&repository_id);
                }
                Vec::new()
            }
            Event::AppsResolved {
                generation,
                answers,
            } => {
                if generation == self.generation {
                    for answer in answers {
                        match answer.error {
                            Some(message) => self.apps.failed(&answer.call_id, message),
                            None => self.apps.resolved(&answer.call_id, answer.app),
                        }
                    }
                }
                Vec::new()
            }
            Event::SurfaceMessage {
                call_id,
                json,
                dark,
            } => {
                let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
                    return Vec::new();
                };
                let Some(call) = self.call(&call_id) else {
                    return Vec::new();
                };
                let context = apps::CallContext {
                    turn_id: call.turn_id,
                    input: &call.input,
                    result: call.result.as_ref().map(|(o, e)| (o.as_str(), *e)),
                };
                self.apps
                    .message(chat_id, &call_id, &json, call.visual, context, dark)
            }
            Event::AppToolAnswered {
                call_id,
                request_id,
                result,
            } => {
                self.apps.answered(&call_id, &request_id, result);
                Vec::new()
            }
            Event::AppAskAnswered {
                call_id,
                ask_id,
                choice,
            } => match self.chat_id.filter(|_| self.online) {
                Some(chat_id) => self.apps.answer(chat_id, &call_id, ask_id, choice),
                None => Vec::new(),
            },
            Event::EnterAppFullscreen { call_id } => {
                self.apps.enter_fullscreen(&call_id);
                Vec::new()
            }
            Event::LeaveAppFullscreen => {
                self.apps.leave_fullscreen();
                Vec::new()
            }
            Event::AppFileSaved {
                call_id,
                request_id,
                result,
            } => {
                if let Some(request_id) = request_id {
                    self.apps.answered(
                        &call_id,
                        &request_id,
                        result.map(|name| serde_json::json!({ "savedAs": name })),
                    );
                    Vec::new()
                } else if let Err(message) = result {
                    vec![Effect::Toast(Toast::error(
                        "Could not save the file",
                        message,
                    ))]
                } else {
                    Vec::new()
                }
            }
            Event::Refresh => {
                self.apps.retry_unavailable();
                self.load()
            }
            Event::Opened => self.load(),
            Event::LoadEarlier => match (self.chat_id, self.earlier) {
                (Some(chat_id), Some(before))
                    if self.online && !self.loading_earlier && !self.loading =>
                {
                    self.generation += 1;
                    self.loading_earlier = true;
                    vec![Effect::LoadConversation {
                        chat_id,
                        before: Some(before),
                        generation: self.generation,
                    }]
                }
                _ => Vec::new(),
            },
            Event::Loaded {
                generation,
                before,
                chat,
                page,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.error = None;
                if before.is_none() {
                    self.not_found = chat.is_none();
                }
                // A thread read again (a reconnect, a rewind) can bring a request that is still
                // waiting. Everything else a load brings is history.
                let reread = before.is_none() && self.loaded && !self.from_cache;
                if before.is_none() && self.from_cache {
                    // The cached thread may miss removals: the daemon's answer replaces it.
                    self.from_cache = false;
                    self.loaded = false;
                    self.turns.clear();
                    self.applied.clear();
                    self.earlier = None;
                    self.cursor = 0;
                }
                if let Some(item) = chat {
                    self.chat = Some(item.chat);
                }
                if before.is_none() {
                    self.agent_sessions = page.agent_sessions;
                } else {
                    for session in page.agent_sessions {
                        upsert_session(&mut self.agent_sessions, session);
                    }
                }
                for turn in page.turns {
                    upsert_by_seq(&mut self.turns, turn.turn);
                    for event in &turn.events {
                        if self.apply_event(event) && reread {
                            self.announce_event(event, true);
                        }
                    }
                }
                if before.is_none() {
                    // After the page's own events, which hold its turns being added.
                    self.undo_edit = page.undo_edit;
                    self.goal = page.goal;
                }
                if before.is_some() {
                    self.loading_earlier = false;
                    self.earlier = page.earlier;
                    return Vec::new();
                }
                self.loading = false;
                if !self.loaded {
                    self.earlier = page.earlier;
                }
                self.loaded = true;
                self.cursor = self.cursor.max(page.last_event_id);
                self.subscribe(Duration::ZERO)
            }
            Event::LoadFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.loading = false;
                    self.loading_earlier = false;
                    self.find_load_failed();
                    self.not_found = failure.kind == FailureKind::NotFound;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::StreamStarted { generation } => {
                if generation != self.stream_generation {
                    return Vec::new();
                }
                self.stream_up = true;
                // The daemon sends no first `sessionChanged`: read it now that the stream is
                // accepted, so a change between the two is streamed, not missed. The Agents list
                // is read with it.
                let mut effects: Vec<Effect> = self
                    .chat_id
                    .map(|chat_id| Effect::LoadChatSession {
                        chat_id,
                        generation,
                    })
                    .into_iter()
                    .collect();
                effects.extend(self.load_children());
                effects.extend(self.load_issue_links());
                effects.extend(self.load_removed_captures());
                effects.extend(self.chat_id.map(|chat_id| Effect::LoadWakeOnPr { chat_id }));
                effects
            }
            Event::SessionLoaded {
                generation,
                session,
            } => {
                if generation == self.stream_generation
                    && !self.session_streamed
                    && Some(session.chat_id) == self.chat_id
                {
                    self.session = Some(session);
                    return self.arm_tick();
                }
                Vec::new()
            }
            Event::AnnouncementDue { generation } => {
                if generation >> 24 == self.stream_generation >> 24 {
                    self.announcer.flush();
                }
                Vec::new()
            }
            Event::Ticked { generation } => {
                // Any tick of this conversation (its epoch is the generation's high bits) frees
                // the timer, even one that outlived a resubscribe.
                if generation >> 24 == self.stream_generation >> 24 {
                    self.ticking = false;
                    let mut effects = Vec::new();
                    // A child's state moves on its own stream: read it while one works.
                    if self.children.iter().any(|c| c.state.is_active()) {
                        effects.extend(self.load_children());
                    }
                    effects.extend(self.arm_tick());
                    return effects;
                }
                Vec::new()
            }
            Event::ChildrenLoaded {
                generation,
                children,
            } => {
                if generation == self.stream_generation {
                    self.children = children;
                    return self.arm_tick();
                }
                Vec::new()
            }
            Event::ChildPermissionAnswerTapped {
                child_chat_id,
                child_turn_id,
                request_id,
                choice,
            } => {
                if !self.online {
                    return Vec::new();
                }
                let Some(in_flight) = self
                    .turns
                    .iter_mut()
                    .find_map(|t| t.child_askable(child_turn_id, &request_id))
                else {
                    return Vec::new();
                };
                *in_flight = true;
                vec![Effect::RespondPermission {
                    chat_id: child_chat_id,
                    turn_id: child_turn_id,
                    request_id,
                    choice,
                    message: None,
                    rule: None,
                }]
            }
            Event::StreamFailed {
                generation,
                failure,
            } => {
                if generation == self.stream_generation {
                    self.stream_up = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::StreamEnded { generation } => {
                if generation == self.stream_generation && self.online {
                    self.subscribe(RESUBSCRIBE_DELAY)
                } else {
                    Vec::new()
                }
            }
            Event::Streamed { generation, item } => {
                if generation == self.stream_generation {
                    return self.stream_item(item);
                }
                Vec::new()
            }
            Event::StopTapped => match self.chat_id {
                Some(chat_id) if self.online && self.can_stop() => {
                    vec![Effect::CancelChat { chat_id }]
                }
                _ => Vec::new(),
            },
            Event::PermissionAnswerTapped {
                turn_id,
                request_id,
                choice,
                message,
                scope,
            } => {
                let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
                    return Vec::new();
                };
                // "Allow on every run" adds one of the scopes its offer lists, and only while it
                // can be chosen: without one there is nothing to send.
                let granted = if choice == PermissionChoice::AllowOnAutomation {
                    let Some((rule, granted)) = self
                        .automation_offer(turn_id, &request_id)
                        .and_then(|offer| automation_pick(offer, scope))
                    else {
                        return Vec::new();
                    };
                    Some((rule, granted))
                } else {
                    None
                };
                // The picked scope, formed from the request as the card offered it.
                let rule = match (choice, scope) {
                    (PermissionChoice::AllowOnAutomation, _) => {
                        granted.as_ref().map(|(rule, _)| rule.clone())
                    }
                    (PermissionChoice::AlwaysAllow, Some(index)) => self
                        .turns
                        .iter()
                        .find(|t| t.turn.id == turn_id)
                        .and_then(|t| t.rule_scopes(&request_id).into_iter().nth(index)),
                    (PermissionChoice::AlwaysAllowInRepository, index) => {
                        // Only one of the rules otd offered; without an offer there is no row.
                        let Some(offer) = self.repository_offer(turn_id, &request_id) else {
                            return Vec::new();
                        };
                        let index = index
                            .filter(|i| *i < offer.scopes.len())
                            .unwrap_or(offer.default_scope as usize);
                        offer.scopes.get(index).cloned()
                    }
                    _ => None,
                };
                // Only a running turn's prompt can be answered, and only once.
                let Some(in_flight) = self
                    .turns
                    .iter_mut()
                    .find(|t| t.turn.id == turn_id && t.turn.status == TurnStatus::Running)
                    .filter(|t| !t.is_question(&request_id))
                    .and_then(|t| t.askable(&request_id))
                else {
                    return Vec::new();
                };
                *in_flight = true;
                if let Some((_, granted)) = granted {
                    self.automation_grants
                        .insert((turn_id, request_id.clone()), granted);
                }
                let message = match choice {
                    PermissionChoice::Deny => message
                        .map(|m| m.trim().to_owned())
                        .filter(|m| !m.is_empty()),
                    PermissionChoice::Allow
                    | PermissionChoice::AlwaysAllow
                    | PermissionChoice::AllowOnAutomation
                    | PermissionChoice::AlwaysAllowInRepository => None,
                };
                vec![Effect::RespondPermission {
                    chat_id,
                    turn_id,
                    request_id,
                    choice,
                    message,
                    rule,
                }]
            }
            Event::SecretAnswerTapped {
                turn_id,
                request_id,
                answer,
            } => {
                // Never queued: with no connection there is nothing to send and nothing is kept.
                let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
                    return Vec::new();
                };
                if matches!(&answer, SecretAnswer::Save { value } if value.trim().is_empty()) {
                    return Vec::new();
                }
                let Some(in_flight) = self
                    .turns
                    .iter_mut()
                    .find(|t| t.turn.id == turn_id && t.turn.status == TurnStatus::Running)
                    .and_then(|t| t.askable_secret(&request_id))
                else {
                    return Vec::new();
                };
                *in_flight = true;
                self.secret_problems.remove(&(turn_id, request_id.clone()));
                vec![Effect::AnswerSecret {
                    chat_id,
                    turn_id,
                    request_id,
                    answer,
                }]
            }
            Event::SecretAnswerFailed {
                turn_id,
                request_id,
                problem,
            } => {
                let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id) else {
                    return Vec::new();
                };
                for item in &mut turn.items {
                    if let Item::Secret {
                        request_id: id,
                        in_flight,
                        ..
                    } = item
                        && *id == request_id
                    {
                        *in_flight = false;
                    }
                }
                self.secret_problems.insert((turn_id, request_id), problem);
                // Maybe answered elsewhere, or its turn ended: read how it stands.
                self.load()
            }
            Event::SecretRemoveTapped { secret_id } => {
                let there = self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.secrets.iter().any(|file| file.id == secret_id));
                if self.online && there {
                    vec![Effect::RemoveSecret { secret_id }]
                } else {
                    Vec::new()
                }
            }
            Event::SecretRemoveFailed { message } => vec![Effect::Toast(Toast::error(
                "Could not remove the secret",
                message,
            ))],
            Event::WakeOnPrLoaded { chat_id, on } => {
                // A read that crossed a save would put the old value back.
                if Some(chat_id) == self.chat_id && !self.wake_saving {
                    self.wake_on_pr = Some(on);
                }
                Vec::new()
            }
            Event::WakeOnPrToggled { on } => {
                let Some(chat_id) = self
                    .chat_id
                    .filter(|_| self.online && !self.wake_saving && self.wake_on_pr == Some(!on))
                else {
                    return Vec::new();
                };
                self.wake_on_pr = Some(on);
                self.wake_saving = true;
                vec![Effect::SetWakeOnPr { chat_id, on }]
            }
            Event::WakeOnPrSaved { chat_id } => {
                if Some(chat_id) == self.chat_id {
                    self.wake_saving = false;
                }
                Vec::new()
            }
            Event::WakeOnPrSaveFailed {
                chat_id,
                on,
                message,
            } => {
                if Some(chat_id) != self.chat_id {
                    return Vec::new();
                }
                self.wake_saving = false;
                self.wake_on_pr = Some(!on);
                message
                    .map(|message| {
                        Effect::Toast(Toast::error(
                            "Could not change Wake on PR activity",
                            message,
                        ))
                    })
                    .into_iter()
                    .collect()
            }
            Event::RevokeRuleTapped { rule_id } => match self.chat_id.filter(|_| self.online) {
                Some(chat_id)
                    if self
                        .session
                        .as_ref()
                        .is_some_and(|s| s.allowed.iter().any(|r| r.id == rule_id)) =>
                {
                    vec![Effect::RevokeChatRule { chat_id, rule_id }]
                }
                _ => Vec::new(),
            },
            Event::QuestionAnswerTapped {
                turn_id,
                request_id,
                answers,
                attachments,
            } => {
                let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
                    return Vec::new();
                };
                let answers = match answers.map(|a| clean_answers(a, &attachments)) {
                    // An answer with a blank question is not an answer: keep the card open.
                    Some(None) => return Vec::new(),
                    Some(Some(answers)) => Some(answers),
                    None => None,
                };
                // A declined question takes no files.
                let attachments = match answers {
                    Some(_) => attachments,
                    None => QuestionAttachments::new(),
                };
                let Some(in_flight) = self
                    .turns
                    .iter_mut()
                    .find(|t| t.turn.id == turn_id && t.turn.status == TurnStatus::Running)
                    .filter(|t| t.is_question(&request_id))
                    .and_then(|t| t.askable(&request_id))
                else {
                    return Vec::new();
                };
                *in_flight = true;
                vec![Effect::AnswerQuestion {
                    chat_id,
                    turn_id,
                    request_id,
                    answers,
                    attachments,
                }]
            }
            Event::PermissionAnswerFailed {
                turn_id,
                request_id,
                message,
            } => {
                // A bubbled-up child prompt names the child's turn, not one of ours.
                for turn in &mut self.turns {
                    for item in &mut turn.items {
                        if let Item::ChildAsk {
                            child_turn_id,
                            request_id: id,
                            in_flight,
                            ..
                        } = item
                            && *child_turn_id == turn_id
                            && *id == request_id
                        {
                            *in_flight = false;
                        }
                    }
                }
                if let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id) {
                    for item in &mut turn.items {
                        if let Item::Permission {
                            request_id: id,
                            in_flight,
                            ..
                        }
                        | Item::Question {
                            request_id: id,
                            in_flight,
                            ..
                        } = item
                            && *id == request_id
                        {
                            *in_flight = false;
                        }
                    }
                }
                // Not granted after all; and the automation may have changed under the offer (its
                // list filled up, it was deleted), so it is read again.
                let key = (turn_id, request_id);
                self.automation_grants.remove(&key);
                self.automation_offers.remove(&key);
                // A conflict means the prompt was answered elsewhere or its turn ended: read the
                // thread again so the resolved event or the settled status shows.
                let mut effects = self.load();
                effects.extend(message.map(|message| {
                    Effect::Toast(Toast::error("Could not send your answer", message))
                }));
                effects
            }
            Event::AutomationOfferLoaded {
                turn_id,
                request_id,
                offer,
            } => {
                let key = (turn_id, request_id);
                if self.automation_offers.contains_key(&key) {
                    self.automation_offers.insert(key, offer);
                }
                Vec::new()
            }
            Event::PushHooksLoaded {
                turn_id,
                request_id,
                hooks,
            } => {
                if let Some(held) = self.push_hooks.get_mut(&(turn_id, request_id)) {
                    *held = hooks;
                }
                Vec::new()
            }
            Event::RepositoryOfferLoaded {
                turn_id,
                request_id,
                offer,
            } => {
                let key = (turn_id, request_id);
                if self.repository_offers.contains_key(&key) {
                    self.repository_offers.insert(key, offer);
                }
                Vec::new()
            }
            Event::QueueEditTapped { turn_id, prompt } => {
                let prompt = prompt.trim().to_owned();
                if self.online
                    && self.waiting(turn_id)
                    && !prompt.is_empty()
                    && prompt_length_refusal(prompt.chars().count()).is_none()
                {
                    vec![Effect::EditQueuedTurn { turn_id, prompt }]
                } else {
                    Vec::new()
                }
            }
            Event::QueueRemoveTapped { turn_id } => {
                if self.online && self.waiting(turn_id) {
                    vec![Effect::RemoveQueuedTurn { turn_id }]
                } else {
                    Vec::new()
                }
            }
            Event::QueueSteerTapped { turn_id } => {
                if self.online && self.waiting(turn_id) {
                    vec![Effect::SteerQueuedTurn { turn_id }]
                } else {
                    Vec::new()
                }
            }
            Event::QueueSendNowTapped { turn_id } => {
                if self.online && self.waiting(turn_id) {
                    vec![Effect::SendQueuedTurnNow { turn_id }]
                } else {
                    Vec::new()
                }
            }
            Event::UsageLimitTapped(action) => self.usage_limit_tapped(action),
            Event::RetryTapped { turn_id } => {
                let Some(chat_id) = self.chat_id else {
                    return Vec::new();
                };
                let Some(turn) = self
                    .turns
                    .iter()
                    .find(|t| t.turn.id == turn_id)
                    .filter(|t| self.can_retry(t))
                    .map(|t| &t.turn)
                else {
                    return Vec::new();
                };
                let effect = Effect::SendChat {
                    token: RETRY_TOKEN,
                    chat_id: Some(chat_id),
                    prompt: turn.prompt.clone(),
                    driver: None,
                    settings: TurnSettings {
                        command_run_id: None,
                        // A retry keeps what the turn was about.
                        subject: turn.subject,
                        model: turn.model.clone(),
                        effort: turn.effort.clone(),
                        access: Some(turn.access),
                        targets: (!turn.targets.is_empty()).then(|| turn.targets.clone()),
                        worktree: None,
                        plan_id: None,
                        browser: None,
                        browser_profile_id: None,
                        devices: None,
                        goal: None,
                    },
                    // An image belongs to the turn that sent it: a retry runs without it.
                    attachments: Vec::new(),
                    secrets: Vec::new(),
                    environment: None,
                };
                self.retrying = true;
                vec![effect]
            }
            Event::TurnChanged { turn } => {
                if Some(turn.chat_id) == self.chat_id {
                    self.error = None;
                    upsert_by_seq(&mut self.turns, turn);
                }
                Vec::new()
            }
            Event::QueueRemoved { turn_id } => {
                self.turns.retain(|t| t.turn.id != turn_id);
                Vec::new()
            }
            Event::Sent { sent } => {
                self.retrying = false;
                self.error = None;
                match self.chat_id {
                    None => {
                        self.chat_id = Some(sent.chat.id);
                        self.chat = Some(sent.chat);
                        self.loaded = true;
                        self.earlier = None;
                        self.cursor = 0;
                        upsert_by_seq(&mut self.turns, sent.turn);
                        self.subscribe(Duration::ZERO)
                    }
                    Some(id) if id == sent.chat.id => {
                        self.chat = Some(sent.chat);
                        // The thread may know this turn already, and later than the send's answer
                        // has it: the plan dock shows a new chat as soon as the list names it. Back
                        // at queued, the turn's requests could not be answered.
                        let known = self.turns.iter().any(|t| {
                            t.turn.id == sent.turn.id && t.turn.status != TurnStatus::Queued
                        });
                        if !known {
                            upsert_by_seq(&mut self.turns, sent.turn);
                        }
                        Vec::new()
                    }
                    Some(_) => Vec::new(),
                }
            }
            Event::GoalControlTapped(action) => match self.chat_id.filter(|_| self.online) {
                Some(chat_id) if self.goal.is_some() && !self.goal_busy => {
                    self.goal_busy = true;
                    vec![Effect::ControlGoal { chat_id, action }]
                }
                _ => Vec::new(),
            },
            Event::GoalControlled { chat_id, goal } => {
                if self.chat_id == Some(chat_id) {
                    self.goal_busy = false;
                    self.goal = goal;
                }
                Vec::new()
            }
            Event::GoalShown => {
                if self.goal.is_some() {
                    self.goal_open = true;
                    Vec::new()
                } else {
                    vec![Effect::Toast(
                        Toast::info("No goal").with_body(goal::NO_GOAL),
                    )]
                }
            }
            Event::GoalDetailsToggled => {
                self.goal_open = !self.goal_open;
                Vec::new()
            }
            Event::ActionFailed { message } => {
                self.retrying = false;
                self.goal_busy = false;
                self.session_command = None;
                message
                    .map(|message| {
                        Effect::Toast(Toast::error("Could not complete the action", message))
                    })
                    .into_iter()
                    .collect()
            }
            Event::IssueLinksLoaded { chat_id, links } => {
                if Some(chat_id) == self.chat_id {
                    self.issue_links = links;
                }
                Vec::new()
            }
            Event::RemovedCapturesLoaded { chat_id, paths } => {
                if Some(chat_id) == self.chat_id {
                    self.removed_captures = paths;
                }
                Vec::new()
            }
            Event::ChatRowChanged { chat } => {
                if Some(chat.id) == self.chat_id {
                    if chat.archived_at.is_none() {
                        self.archived_seen = false;
                    }
                    self.chat = Some(*chat);
                }
                Vec::new()
            }
            Event::ArchivedOnSend => {
                self.retrying = false;
                self.archived_seen = true;
                Vec::new()
            }
            Event::ChatChanged { chat_id } => {
                if Some(chat_id) == self.chat_id {
                    let mut effects = self.load_issue_links();
                    effects.extend(self.load_removed_captures());
                    effects
                } else {
                    Vec::new()
                }
            }
            Event::LinkIssue { reference } => match self.chat_id {
                Some(chat_id) if self.online && self.can_link_issues() => {
                    vec![Effect::LinkChatIssue { chat_id, reference }]
                }
                _ => Vec::new(),
            },
            Event::UnlinkIssueTapped { repository_id, key } => match self.chat_id {
                Some(chat_id) if self.online => {
                    vec![Effect::UnlinkChatIssue {
                        chat_id,
                        repository_id,
                        key,
                    }]
                }
                _ => Vec::new(),
            },
            Event::SessionCommandTapped(command) => {
                let enabled = self
                    .session_actions()
                    .iter()
                    .any(|a| a.command == command && a.enabled);
                match self.chat_id {
                    Some(chat_id) if enabled => {
                        self.session_command = Some(command);
                        vec![Effect::RunSessionCommand { chat_id, command }]
                    }
                    _ => Vec::new(),
                }
            }
            Event::SessionCommandDone { change } => {
                self.session_command = None;
                if let Some(change) = change {
                    upsert_session(&mut self.agent_sessions, change.ended);
                    upsert_session(&mut self.agent_sessions, change.started);
                }
                Vec::new()
            }
        }
    }

    /// The thread on screen has a goal.
    pub(crate) fn has_goal(&self) -> bool {
        self.goal.is_some()
    }

    /// The driver session the next turn resumes: the open session's, else the chat row's.
    fn resume_session(&self) -> Option<&str> {
        match self.agent_sessions.last() {
            Some(open) => open.session_id.as_deref(),
            None => self.chat.as_ref()?.resume_session_id.as_deref(),
        }
    }

    /// Whether the thread's daemon takes secrets, and the thread's live files; `None` until its
    /// session is loaded.
    pub(crate) fn thread_secrets(&self) -> Option<(bool, &[ot_client::domain::ChatSecretFile])> {
        let session = self.session.as_ref()?;
        Some((session.takes_secrets, &session.secrets))
    }

    /// The chat menu's session entries, each enabled or with the reason it is not.
    #[must_use]
    pub fn session_actions(&self) -> Vec<SessionActionView> {
        if self.chat_id.is_none() {
            return Vec::new();
        }
        let blocked = if !self.online {
            Some(OFFLINE_REASON)
        } else if self.session_command.is_some() {
            Some("Working on the last one…")
        } else if self.has_open_turn() {
            Some("Wait for the running turn to finish, or stop it")
        } else {
            None
        };
        let has_session = self.resume_session().is_some();
        // A fork leaves a running turn out, so it does not wait for one.
        let has_reply = self
            .turns
            .iter()
            .any(|t| t.turn.status == TurnStatus::Completed);
        let fork_blocked = if !self.online {
            Some(OFFLINE_REASON)
        } else if self.session_command.is_some() {
            Some("Working on the last one…")
        } else if !has_reply {
            Some("No reply has completed yet")
        } else if !has_session {
            Some("No agent session yet")
        } else {
            None
        };
        let has_turns = self.turns.iter().any(|t| !t.is_waiting());
        SessionCommand::ALL
            .into_iter()
            .map(|command| {
                let reason = if command == SessionCommand::Fork {
                    fork_blocked
                } else {
                    blocked
                };
                let reason = reason.or(match command {
                    SessionCommand::Clear if !has_turns && !has_session => {
                        Some("Nothing to clear yet")
                    }
                    SessionCommand::Compact | SessionCommand::Restart if !has_session => {
                        Some("Send a prompt first")
                    }
                    _ => None,
                });
                SessionActionView {
                    command,
                    label: command.label().to_owned(),
                    enabled: reason.is_none(),
                    disabled_reason: reason.map(str::to_owned),
                }
            })
            .collect()
    }

    /// The turn `chat.compact` sent, shown by its command rather than its (long) prompt.
    fn is_compaction_turn(&self, seq: i64) -> bool {
        self.agent_sessions
            .iter()
            .any(|s| s.compact_turn_seq == Some(seq))
    }

    /// Read the chats this chat delegated (`chat.children`), for the Agents section.
    fn load_children(&mut self) -> Vec<Effect> {
        self.children_stale = false;
        match self.chat_id.filter(|_| self.online) {
            Some(chat_id) => vec![Effect::LoadChildren {
                chat_id,
                generation: self.stream_generation,
            }],
            None => Vec::new(),
        }
    }

    /// Read the chat's linked issues again (online, once it has started).
    fn load_issue_links(&self) -> Vec<Effect> {
        match self.chat_id.filter(|_| self.online) {
            Some(chat_id) => vec![Effect::LoadChatIssueLinks { chat_id }],
            None => Vec::new(),
        }
    }

    /// Read which of the recordings it links to are gone (online, once it has started).
    fn load_removed_captures(&self) -> Vec<Effect> {
        match self.chat_id.filter(|_| self.online) {
            Some(chat_id) => vec![Effect::LoadRemovedCaptures { chat_id }],
            None => Vec::new(),
        }
    }

    /// The "Wake on PR activity" switch, once read. The details column shows it for a thread with
    /// an open pull request.
    #[must_use]
    pub fn wake_on_pr(&self) -> Option<WakeOnPrView> {
        self.wake_on_pr.map(|on| WakeOnPrView {
            label: "Wake on PR activity".to_owned(),
            description: "One thread is woken per pull request when a check fails, a review \
                          arrives or it conflicts."
                .to_owned(),
            on,
            can_toggle: self.online && !self.wake_saving,
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
        })
    }

    /// The chat has started and works in a folder, whose repository an issue is read from.
    #[must_use]
    pub fn can_link_issues(&self) -> bool {
        self.chat_id.is_some() && self.chat.as_ref().is_some_and(|c| !c.targets.is_empty())
    }

    /// The chips of the chat's linked issues.
    fn linked_issue_chips(&self) -> Vec<LinkedIssueChipView> {
        self.issue_links
            .iter()
            .map(|link| LinkedIssueChipView {
                repository_id: link.repository_id.to_string(),
                key: link.key.clone(),
                display_key: link.display_key.clone(),
                title: link.title.clone(),
                url: link.url.clone(),
                sent: link.sent,
                remove_label: format!("Unlink {}", link.display_key),
            })
            .collect()
    }

    /// Ask for a refresh in a second while a tool call runs, or a delegated chat works, so
    /// elapsed times and the Agents list move.
    fn arm_tick(&mut self) -> Vec<Effect> {
        let running = self
            .session
            .as_ref()
            .is_some_and(|s| !s.activity.in_flight.is_empty())
            || self.children.iter().any(|c| c.state.is_active())
            || self.turns.iter().any(TurnState::has_live_activity)
            // The status strip's elapsed time moves while any turn is open, writing too.
            || self.open_turn().is_some()
            || self.turns.iter().any(TurnState::has_pending_request);
        if running && self.online && !self.ticking {
            self.ticking = true;
            vec![Effect::TickChat {
                generation: self.stream_generation,
                delay: DRAWER_TICK,
            }]
        } else {
            Vec::new()
        }
    }

    /// Queue what `event`, just folded in, is worth saying. `needs_only` keeps to what waits on
    /// the user and what failed.
    fn announce_event(&mut self, event: &ChatEvent, needs_only: bool) {
        let Some(turn_id) = event.turn_id else {
            return;
        };
        if event.kind == CHILD_REQUEST_EVENT {
            if let Ok(request) = serde_json::from_value::<ChildRequest>(event.payload.clone()) {
                self.announce_child(request);
            }
            return;
        }
        let mut payload = event.payload.clone();
        if let Value::Object(map) = &mut payload {
            map.entry("kind")
                .or_insert_with(|| Value::String(event.kind.clone()));
        }
        let Ok(agent) = serde_json::from_value::<ChatAgentEvent>(payload) else {
            return;
        };
        let level = self.announcer.level;
        let turn = self.turns.iter().find(|t| t.turn.id == turn_id);
        let phrase = match agent {
            ChatAgentEvent::PermissionRequested {
                request_id,
                tool,
                input,
                description,
                blocked_path,
            } => {
                // Already answered: a load holds both ends.
                if turn.is_some_and(|t| t.resolutions.contains_key(&request_id)) {
                    return;
                }
                let card = permission_card(
                    &tool,
                    &input,
                    description.as_deref(),
                    blocked_path.as_deref(),
                    None,
                );
                let base = self.working_directory();
                let what = [card.body, card.target]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        permission_summary(&tool, &input, description.as_deref(), base.as_deref())
                    });
                Phrase::Request {
                    text: format!(
                        "Permission needed. {} {}",
                        card.title,
                        announce::line(&what)
                    ),
                    key: request_id,
                }
            }
            ChatAgentEvent::QuestionAsked {
                request_id,
                questions,
            } => {
                if turn.is_some_and(|t| t.answered.contains_key(&request_id)) {
                    return;
                }
                let asked: Vec<String> = questions
                    .iter()
                    .map(|q| announce::line(&q.question))
                    .collect();
                Phrase::Request {
                    key: request_id,
                    text: format!("The agent asks: {}", asked.join(" ")),
                }
            }
            ChatAgentEvent::SecretRequested { request_id, .. }
                if turn.is_some_and(|t| t.secret_outcomes.contains_key(&request_id)) =>
            {
                return;
            }
            ChatAgentEvent::SecretRequested { request_id, ask } => Phrase::Request {
                key: request_id,
                text: format!(
                    "The agent asks for a secret: {}. {}",
                    ask.name,
                    announce::line(&ask.reason)
                ),
            },
            ChatAgentEvent::PermissionResolved { request_id, .. }
            | ChatAgentEvent::SecretResolved { request_id, .. }
            | ChatAgentEvent::QuestionAnswered { request_id, .. } => {
                self.announcer.answered(&request_id);
                return;
            }
            ChatAgentEvent::Finished { outcome, .. } => match outcome {
                ChatRunOutcome::Success => return,
                ChatRunOutcome::Error { message } | ChatRunOutcome::ContextOverflow { message } => {
                    Phrase::Error(format!("Error: {}", announce::line(&message)))
                }
                ChatRunOutcome::UsageLimited { .. } => {
                    Phrase::Error("Error: usage limit reached".to_owned())
                }
            },
            ChatAgentEvent::Text { text }
                if !needs_only && level != AnnouncementLevel::StatusOnly =>
            {
                let spoken = ot_markdown::to_spoken_text(&ot_markdown::parse(&text));
                if spoken.is_empty() {
                    return;
                }
                Phrase::Message(spoken)
            }
            ChatAgentEvent::ToolCall { name, input, .. }
                if !needs_only && level == AnnouncementLevel::Everything =>
            {
                Phrase::Step(if is_visual_tool(&name) {
                    "Drawing a visual".to_owned()
                } else {
                    let (kind, target) = self.spoken_call(&name, &input);
                    announce::line(&format!("{} {target}", kind.live_verb()))
                })
            }
            ChatAgentEvent::ToolResult {
                id, is_error: true, ..
            } if !needs_only && level == AnnouncementLevel::Everything => {
                let call = turn.and_then(|t| {
                    t.items.iter().find_map(|item| match item {
                        Item::Tool {
                            call_id,
                            name,
                            input,
                            ..
                        } if *call_id == id => Some((name, input)),
                        _ => None,
                    })
                });
                Phrase::Step(match call {
                    Some((name, input)) => {
                        let (_, target) = self.spoken_call(name, input);
                        announce::line(&format!("Failed: {name} {target}"))
                    }
                    None => "A tool call failed".to_owned(),
                })
            }
            _ => return,
        };
        self.announcer.push(phrase);
    }

    /// A tool call's kind and target, as the activity line names them.
    fn spoken_call(&self, name: &str, input: &Value) -> (ActivityKind, String) {
        let category = ToolCategory::of_tool(name);
        let kind = ActivityKind::of(category);
        let base = self.working_directory();
        let summary = tool_summary(category, input);
        let target = relative_to(&summary, base.as_deref());
        let target = if target.is_empty() {
            name.to_owned()
        } else {
            target
        };
        (kind, target)
    }

    /// A delegated chat asks, or its request was settled.
    fn announce_child(&mut self, request: ChildRequest) {
        let who = request.child_title;
        let phrase = match request.event {
            ChatAgentEvent::PermissionRequested {
                request_id,
                tool,
                input,
                description,
                ..
            } => Phrase::Request {
                text: format!(
                    "{who} needs permission for {}: {}",
                    tool_label(&tool),
                    announce::line(&permission_summary(
                        &tool,
                        &input,
                        description.as_deref(),
                        None
                    ))
                ),
                key: request_id,
            },
            ChatAgentEvent::QuestionAsked {
                request_id,
                questions,
            } => Phrase::Request {
                key: request_id,
                text: format!(
                    "{who} asks: {}",
                    announce::line(questions.first().map_or("", |q| q.question.as_str()))
                ),
            },
            ChatAgentEvent::SecretRequested { request_id, ask } => Phrase::Request {
                key: request_id,
                text: format!("{who} asks for a secret: {}", ask.name),
            },
            ChatAgentEvent::PermissionResolved { request_id, .. }
            | ChatAgentEvent::SecretResolved { request_id, .. }
            | ChatAgentEvent::QuestionAnswered { request_id, .. } => {
                self.announcer.answered(&request_id);
                return;
            }
            _ => return,
        };
        self.announcer.push(phrase);
    }

    /// After every change: take in the state, the asks of MCP Apps and the banner's error, and
    /// schedule what is waiting to be said.
    fn announce(&mut self) -> Vec<Effect> {
        for (id, text) in self.apps.pending_asks() {
            if id > self.announced_ask {
                self.announced_ask = id;
                self.announcer.push(Phrase::Request {
                    key: format!("app-{id}"),
                    text: format!("Permission needed. {}", announce::line(&text)),
                });
            }
        }
        if self.error != self.announced_error {
            self.announced_error.clone_from(&self.error);
            if let Some(error) = &self.error {
                self.announcer
                    .push(Phrase::Error(format!("Error: {}", announce::line(error))));
            }
        }
        // Until the thread has loaded and its stream is up, it is still opening.
        let (phase, phase_label) = self.phase();
        if self.loaded && (phase != ChatPhase::Connecting || self.announcer.listening()) {
            let can_stop = self.online && self.can_stop();
            let stop_disabled_reason =
                (!self.online && self.open_turn().is_some()).then_some(OFFLINE_REASON);
            let (state, label, _) = status_strip::state_of(&status_strip::StripInput {
                phase,
                phase_label: &phase_label,
                status: self.thread_status(),
                group: None,
                started_ms: self.open_turn().map(|open| open.turn.created_at.0),
                now_ms: 0,
                can_stop,
                stop_disabled_reason,
                announcement: "",
            });
            let waiting = state == StripState::Waiting;
            let said = if waiting {
                format!("{label}: {}", self.waiting_for())
            } else {
                label.clone()
            };
            self.announcer.state(&label, said, waiting);
        }
        if !self.announcer.arm() {
            return Vec::new();
        }
        vec![Effect::AnnounceChat {
            generation: self.stream_generation,
            delay: JOIN_DELAY,
        }]
    }

    fn waiting_for(&self) -> &'static str {
        let approval = self.open_turn().is_some_and(|t| {
            t.items.iter().any(|item| {
                matches!(
                    item,
                    Item::Permission {
                        resolution: None,
                        ..
                    }
                )
            })
        });
        let secret = self.open_turn().is_some_and(|t| {
            t.items
                .iter()
                .any(|item| matches!(item, Item::Secret { outcome: None, .. }))
        });
        if approval {
            "Needs approval"
        } else if secret {
            "Needs a secret"
        } else {
            "Needs your answer"
        }
    }

    fn stream_item(&mut self, item: ChatStreamEvent) -> Vec<Effect> {
        match item {
            ChatStreamEvent::Event { event } => {
                self.cursor = self.cursor.max(event.id);
                if self.apply_event(&event) {
                    self.announce_event(&event, false);
                }
                if self.children_stale {
                    return self.load_children();
                }
                return self.arm_tick();
            }
            ChatStreamEvent::Delta {
                chat_id,
                turn_id,
                text,
            } => {
                if Some(chat_id) == self.chat_id
                    && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    turn.partial.get_or_insert_with(String::new).push_str(&text);
                }
            }
            ChatStreamEvent::Snapshot {
                chat_id,
                turn_id,
                text,
            } => {
                if Some(chat_id) == self.chat_id
                    && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    turn.partial = (!text.is_empty()).then_some(text);
                }
            }
            ChatStreamEvent::ToolOutput {
                chat_id,
                turn_id,
                call_id,
                output,
            } => {
                if Some(chat_id) == self.chat_id
                    && let Some(turn) = self.turns.iter_mut().find(|t| t.turn.id == turn_id)
                {
                    // Bounded here too, whatever the daemon sends.
                    turn.outputs.insert(call_id, OutputTail::of(&output).text());
                }
            }
            ChatStreamEvent::SessionChanged { session } => {
                if Some(session.chat_id) == self.chat_id {
                    self.session = Some(session);
                    self.session_streamed = true;
                    return self.arm_tick();
                }
            }
        }
        Vec::new()
    }

    /// The chat's working directory (its first target), when the session is known.
    fn working_directory(&self) -> Option<String> {
        self.session
            .as_ref()?
            .targets
            .iter()
            .find(|t| t.is_working_directory)
            .map(|t| t.path.clone())
    }

    /// The files an edit wrote that are in one of the thread's repositories, to open their diffs
    /// from the step. `base` is the working directory a relative path is taken from.
    fn step_files(
        &self,
        input: &Value,
        base: Option<&str>,
        turn_id: Option<&str>,
    ) -> Vec<StepFileView> {
        // The session's checkouts, and what only the changes know: submodules.
        let mut roots: Vec<(&str, &str)> = self
            .session
            .iter()
            .flat_map(|s| &s.targets)
            .map(|t| (t.path.as_str(), t.display_name.as_str()))
            .collect();
        for root in self.changes.roots() {
            if !roots.iter().any(|(path, _)| *path == root.0) {
                roots.push(root);
            }
        }
        step_diff::edited_paths(input)
            .iter()
            .filter_map(|written| {
                let path = step_diff::absolute(written, base)?;
                let (index, relative) =
                    step_diff::locate(&path, roots.iter().map(|(root, _)| *root))?;
                let label = if roots.len() > 1 {
                    format!("{relative} in {}", roots[index].1)
                } else {
                    relative
                };
                Some(StepFileView {
                    path,
                    accessible_label: format!("Open diff of {label}"),
                    label,
                    turn_id: turn_id.map(str::to_owned),
                })
            })
            .collect()
    }

    fn can_stop(&self) -> bool {
        self.open_turn()
            .is_some_and(|t| t.turn.cancel_requested_at.is_none())
    }

    /// Only the newest turn, once settled badly and with nothing running, can be retried.
    /// Whether the chat is archived: no turn can be sent to it until it is unarchived.
    #[must_use]
    pub fn archived(&self) -> bool {
        self.archived_seen || self.chat.as_ref().is_some_and(|c| c.archived_at.is_some())
    }

    /// The thread can be moved to another machine now: nothing is running or queued in it, it
    /// is not archived, and it is not a subagent's.
    fn can_continue_on_now(&self) -> bool {
        !self.has_open_turn()
            && !self.archived()
            && !self.turns.is_empty()
            && self.chat.as_ref().is_none_or(|chat| !chat.native_subagent)
    }

    /// The link of the thread a move just made, once: the app opens it.
    pub(crate) fn take_continue_open(&mut self) -> Option<String> {
        self.continue_on.take_open_link()
    }

    /// The linked machines this device starred, by name: the picker lists them first.
    pub(crate) fn set_favorite_machines(&mut self, favorites: Vec<String>) {
        self.continue_on.set_favorites(favorites);
    }

    fn can_retry(&self, state: &TurnState) -> bool {
        !self.archived()
            && self.online
            && !self.retrying
            && !self.has_open_turn()
            && matches!(
                state.turn.status,
                TurnStatus::Failed | TurnStatus::Interrupted
            )
            && self.is_latest_settled(state)
    }

    /// Whether `state` is the thread's latest turn that is not waiting in the queue.
    fn is_latest_settled(&self, state: &TurnState) -> bool {
        self.turns
            .iter()
            .rev()
            .find(|t| !t.is_waiting())
            .is_some_and(|last| last.turn.id == state.turn.id)
    }

    /// The usage-limit card of the latest turn, which stopped on a limit resetting at `resets_at`.
    fn usage_limit_card(&self, resets_at: Option<i64>) -> usage_limit::Card<'_> {
        usage_limit::Card {
            chat_id: self.chat_id.map(|id| id.to_string()).unwrap_or_default(),
            resets_at,
            chat: self.chat.as_ref(),
            now_ms: self.clock.now_ms(),
            utc_offset_secs: self.utc_offset_secs,
            online: self.online,
            busy: self.retrying || self.has_open_turn(),
        }
    }

    /// The latest turn's usage limit reset, when that turn stopped on a limit.
    fn latest_usage_limit(&self) -> Option<(&ChatTurn, Option<i64>)> {
        let last = self.turns.iter().rev().find(|t| !t.is_waiting())?;
        match last.finished().map(|(outcome, ..)| outcome) {
            Some(ChatRunOutcome::UsageLimited { resets_at, .. }) => Some((&last.turn, *resets_at)),
            _ => None,
        }
    }

    /// A button of the usage-limit card.
    fn usage_limit_tapped(&mut self, action: UsageLimitAction) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| !self.archived()) else {
            return Vec::new();
        };
        let Some((turn, resets_at)) = self.latest_usage_limit() else {
            return Vec::new();
        };
        let card = self.usage_limit_card(resets_at);
        if !card.view().enabled {
            return Vec::new();
        }
        match action {
            UsageLimitAction::ResumeNow => {
                // As a retry does, the resume runs as the limited turn did.
                let effect = Effect::SendChat {
                    token: RETRY_TOKEN,
                    chat_id: Some(chat_id),
                    prompt: usage_limit::resume_prompt().to_owned(),
                    driver: None,
                    settings: TurnSettings {
                        command_run_id: None,
                        subject: turn.subject,
                        model: turn.model.clone(),
                        effort: turn.effort.clone(),
                        access: Some(turn.access),
                        targets: (!turn.targets.is_empty()).then(|| turn.targets.clone()),
                        worktree: None,
                        plan_id: None,
                        browser: None,
                        browser_profile_id: None,
                        devices: None,
                        goal: None,
                    },
                    attachments: Vec::new(),
                    secrets: Vec::new(),
                    environment: None,
                };
                self.retrying = true;
                vec![effect]
            }
            UsageLimitAction::ResumeAtReset => {
                if card.view().resume_at_label.is_none() {
                    return Vec::new();
                }
                vec![Effect::ResumeChatAtReset { chat_id }]
            }
            UsageLimitAction::SnoozeUntilReset => match card.snooze_until() {
                Some(until) => vec![Effect::SnoozeChat {
                    chat_id,
                    until: Some(until),
                }],
                None => Vec::new(),
            },
            UsageLimitAction::CancelResume => {
                if self.chat.as_ref().is_some_and(|c| c.resume_at.is_some()) {
                    vec![Effect::CancelChatResume { chat_id }]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn phase(&self) -> (ChatPhase, String) {
        if self.chat_id.is_some() && self.online && (!self.loaded || !self.stream_up) {
            return (ChatPhase::Connecting, "Connecting…".to_owned());
        }
        let Some(turn) = self.open_turn() else {
            return (ChatPhase::Idle, String::new());
        };
        if turn.partial.as_deref().is_some_and(|p| !p.is_empty()) {
            return (ChatPhase::Writing, "Writing…".to_owned());
        }
        match turn.items.last() {
            Some(Item::Tool {
                name, result: None, ..
            }) if is_visual_tool(name) => (ChatPhase::RunningTool, "Drawing a visual…".to_owned()),
            Some(Item::Tool {
                name, result: None, ..
            }) => (ChatPhase::RunningTool, format!("Running {name}…")),
            Some(
                Item::Permission {
                    resolution: None, ..
                }
                | Item::Question { answer: None, .. }
                | Item::Secret { outcome: None, .. },
            ) => (ChatPhase::Thinking, "Waiting for your answer…".to_owned()),
            _ => (ChatPhase::Thinking, "Thinking…".to_owned()),
        }
    }

    /// The answered and pending asks of surface `call_id`, below it. `who` names the surface.
    fn push_asks(&self, items: &mut Vec<TurnItemView>, call_id: &str, who: &str) {
        let (decided, pending) = self.apps.asks(call_id, who);
        items.extend(
            decided
                .into_iter()
                .map(|decided| TurnItemView::AppAskDecided { decided }),
        );
        items.extend(pending.into_iter().map(|ask| TurnItemView::AppAsk {
            call_id: call_id.to_owned(),
            ask,
            can_respond: self.online,
        }));
    }

    /// Fold a turn's steps into its one activity line, at `slot` in `items` (where the first step
    /// happened), so text that comes later sits below it and does not move as steps arrive.
    fn insert_activity(
        &self,
        state: &TurnState,
        run: Vec<StepSource>,
        slot: usize,
        items: &mut Vec<TurnItemView>,
        cost_label: Option<String>,
        hidden: &mut Hidden,
    ) {
        let mode = hidden.mode;
        let streaming = state.partial.as_deref().is_some_and(|p| !p.is_empty());
        let newest = state
            .items
            .iter()
            .rev()
            .find(|item| !matches!(item, Item::Finished { .. }));
        let live = !streaming
            && match newest {
                Some(Item::Thinking { .. }) => true,
                Some(Item::Tool { name, result, .. }) => {
                    !is_visual_tool(name) || result.as_ref().is_some_and(|r| r.is_error)
                }
                _ => false,
            };
        let waiting = state.items.iter().find_map(|item| match item {
            Item::Permission {
                resolution: None, ..
            } => Some("Needs approval"),
            Item::Question { answer: None, .. } => Some("Needs your answer"),
            Item::Secret { outcome: None, .. } => Some("Needs a secret"),
            _ => None,
        });
        let turn = TurnActivity {
            turn_id: &state.turn.id.to_string(),
            running: state.is_open(),
            live,
            waiting,
            cost_label,
            now_ms: self.clock.now_ms(),
            unsuccessful_only: mode == ActivityVisibility::HideSuccessful,
        };
        let open = OpenState {
            groups: &self.open_groups,
            steps: &self.open_steps,
            filters: &self.activity_filters,
        };
        let slot = slot.min(items.len());
        let steps = run.len();
        let group = match mode {
            ActivityVisibility::ShowAll | ActivityVisibility::HideSuccessful => {
                activity::group(&turn, run, &open)
            }
            ActivityVisibility::HideAll | ActivityVisibility::Zen => None,
        };
        hidden.steps = steps - group.as_ref().map_or(0, |g| g.step_count as usize);
        if hidden.steps > 0 {
            // The line saying so sits after what is left of the activity line.
            hidden.mark(slot);
        }
        if let Some(group) = group {
            if let Some(at) = hidden.at.as_mut().filter(|at| **at >= slot) {
                *at += 1;
            }
            items.insert(slot, TurnItemView::Activity { group });
        }
    }

    /// The ids of every activity group of the thread, oldest first.
    fn group_ids(&self) -> Vec<String> {
        self.turns
            .iter()
            .flat_map(|state| self.turn_view(state).items)
            .filter_map(|item| match item {
                TurnItemView::Activity { group } => Some(group.id),
                _ => None,
            })
            .collect()
    }

    /// Open or close one turn in full, whatever the visibility choice: its activity line opens
    /// with it. Find opens a turn the same way (`find.rs`).
    fn toggle_hidden_steps(&mut self, turn_id: String) {
        let groups: Vec<String> = self
            .turns
            .iter()
            .filter(|t| t.turn.id.to_string() == turn_id)
            .flat_map(|t| self.turn_view_in(t, ActivityVisibility::ShowAll).0.items)
            .filter_map(|item| match item {
                TurnItemView::Activity { group } => Some(group.id),
                _ => None,
            })
            .collect();
        // Opening the turn opens its line too: the hidden steps are what was asked for.
        if self.revealed_turns.remove(&turn_id) {
            for id in groups {
                self.open_groups.remove(&id);
            }
        } else {
            self.revealed_turns.insert(turn_id);
            self.open_groups.extend(groups);
        }
    }

    /// The visibility a turn is drawn under: the choice, but whole when it failed or was stopped.
    fn effective_visibility(&self, state: &TurnState) -> ActivityVisibility {
        let ended_badly = matches!(
            state.turn.status,
            TurnStatus::Failed | TurnStatus::Cancelled | TurnStatus::Interrupted
        ) || matches!(
            state.finished(),
            Some((
                ChatRunOutcome::Error { .. } | ChatRunOutcome::UsageLimited { .. },
                ..
            ))
        );
        if ended_badly {
            ActivityVisibility::ShowAll
        } else {
            self.visibility
        }
    }

    /// The turn as the visibility choice shows it: whole when the user opened it, or when it
    /// failed or was stopped.
    fn turn_view(&self, state: &TurnState) -> TurnView {
        let mode = self.effective_visibility(state);
        let (mut view, hidden) = self.turn_view_in(state, mode);
        let revealed = self.revealed_turns.contains(&view.id);
        if revealed {
            view = self.turn_view_in(state, ActivityVisibility::ShowAll).0;
        }
        view.hidden = hidden.view(revealed, view.items.len());
        view
    }

    /// The skipped-servers notice of the turn `turn_id`: `None` when the turn before it was left
    /// out of the same set of servers for the same reasons (shown once, then only on a change).
    fn mcp_skipped_view(
        &self,
        turn_id: &ChatTurnId,
        servers: &[McpSkipped],
        repository_id: Option<RepositoryId>,
    ) -> Option<TurnItemView> {
        let key = |servers: &[McpSkipped]| {
            let mut key: Vec<(String, String)> = servers
                .iter()
                .map(|s| (s.name.to_string(), s.reason.to_string()))
                .collect();
            key.sort();
            key
        };
        let index = self.turns.iter().position(|t| t.turn.id == *turn_id)?;
        let before = index.checked_sub(1).and_then(|i| self.turns.get(i));
        let previous = before.and_then(|t| {
            t.items.iter().rev().find_map(|item| match item {
                Item::McpSkipped { servers, .. } => Some(servers),
                _ => None,
            })
        });
        if previous.is_some_and(|previous| key(previous) == key(servers)) {
            return None;
        }
        let lines = McpSkipped::grouped_warnings(servers);
        if let [message] = lines.as_slice()
            && servers.len() == 1
        {
            return Some(TurnItemView::Warning {
                message: message.clone(),
            });
        }
        let link = repository_id.map(|id| id.to_string()).unwrap_or_default();
        let lines = McpSkipped::grouped(servers)
            .into_iter()
            .zip(lines)
            .map(|((_, names), text)| McpSkippedLineView {
                text,
                servers: names
                    .into_iter()
                    .map(|name| McpSkippedServerView {
                        name: name.to_string(),
                        repository_id: link.clone(),
                    })
                    .collect(),
            })
            .collect();
        Some(TurnItemView::McpSkipped {
            summary: format!("{} MCP servers were left out of this run", servers.len()),
            lines,
        })
    }

    /// The turn under `mode`, and what that left out.
    fn turn_view_in(&self, state: &TurnState, mode: ActivityVisibility) -> (TurnView, Hidden) {
        let turn = &state.turn;
        let (status_label, tone) = match turn.status {
            TurnStatus::Queued => ("Starting", Tone::Neutral),
            TurnStatus::Running => ("Running", Tone::Active),
            TurnStatus::Completed => ("Done", Tone::Success),
            TurnStatus::Failed => ("Failed", Tone::Danger),
            TurnStatus::Cancelled => ("Stopped", Tone::Warning),
            TurnStatus::Interrupted => ("Interrupted", Tone::Warning),
        };
        let base = self.working_directory();
        let base = base.as_deref();
        // The turn's id while its snapshot is kept, so a step's diff can open on what it changed.
        let snapshot_turn = Some(turn.id.to_string()).filter(|id| self.changes.has_snapshot(id));
        let mut edited: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut items: Vec<TurnItemView> = Vec::new();
        // Every thought and tool call of the turn, folded into one activity line at `slot`: where
        // the first of them happened.
        let mut run: Vec<StepSource> = Vec::new();
        let mut slot: Option<usize> = None;
        let now = self.clock.now_ms();
        let zen = mode == ActivityVisibility::Zen;
        let mut hidden = Hidden {
            mode,
            ..Hidden::default()
        };
        // Zen shows only the final reply, and a running turn has none yet.
        let reply_start = if state.is_open() {
            state.items.len()
        } else {
            visibility::reply_start(&state.items)
        };
        // Zen keeps a card only while it waits on the user (or fills the window).
        let waits = |call_id: &str| {
            !self.apps.asks(call_id, "").1.is_empty() || self.apps.fullscreen() == Some(call_id)
        };
        let child_waits = |child: ChatId| {
            state.items.iter().any(|item| {
                matches!(item, Item::ChildAsk { child_chat_id, outcome: None, .. }
                    if *child_chat_id == child)
            })
        };
        // The app failures already noted in this turn, by server and message.
        let mut app_failures: HashSet<(Option<&str>, String)> = HashSet::new();
        // The steered messages, each with whether the activity line had begun when it arrived.
        let mut steered: Vec<(bool, SteeredView)> = Vec::new();
        for (index, item) in state.items.iter().enumerate() {
            let next_at = state
                .items
                .get(index + 1)
                .and_then(|next| state.times.get(&next.event_id()))
                .copied();
            match item {
                Item::Text { .. } if zen && index < reply_start => {
                    hidden.messages += 1;
                    hidden.mark(items.len());
                }
                Item::Text { doc, .. } => items.push(TurnItemView::Text { doc: doc.clone() }),
                Item::Thinking { event_id, text } => {
                    slot.get_or_insert(items.len());
                    run.push(StepSource {
                        event_id: *event_id,
                        at_ms: state.times.get(event_id).copied().unwrap_or(now),
                        end_ms: next_at,
                        body: StepBody::Thought { text: text.clone() },
                    });
                }
                Item::Tool {
                    event_id,
                    call_id,
                    name,
                    input,
                    result,
                } => {
                    // A visual shows itself, not its call; a call that failed shows as a call.
                    if is_visual_tool(name)
                        && !result.as_ref().is_some_and(|r| r.is_error)
                        && let Ok(mut visual) = Visual::from_input(input)
                    {
                        // The HTML ot-mcp inlined local images into, once fetched; the input
                        // until then, and for a call whose result names none.
                        if let Some(Some(html)) =
                            kept_visual(item).and_then(|id| self.visuals.get(id))
                        {
                            visual.html.clone_from(html);
                        }
                        if zen && !waits(call_id) {
                            hidden.cards += 1;
                            hidden.mark(items.len());
                            self.push_asks(&mut items, call_id, "The visual");
                            continue;
                        }
                        items.push(TurnItemView::Visual {
                            id: call_id.clone(),
                            label: visual
                                .title
                                .as_ref()
                                .map_or_else(|| "Visual".to_owned(), |t| format!("Visual: {t}")),
                            title: visual.title,
                            html: visual.html,
                            fullscreen: self.apps.fullscreen() == Some(call_id.as_str()),
                        });
                        self.push_asks(&mut items, call_id, "The visual");
                        continue;
                    }
                    let category = ToolCategory::of_tool(name);
                    let call = ToolCallView {
                        id: call_id.clone(),
                        name: name.clone(),
                        category,
                        summary: tool_summary(category, input),
                        input: if input.is_null() {
                            String::new()
                        } else {
                            clip(
                                &serde_json::to_string_pretty(input).unwrap_or_default(),
                                TOOL_TEXT_MAX,
                            )
                        },
                        output: match result {
                            Some(r) => Some(clip(&r.output, TOOL_TEXT_MAX)),
                            None if state.is_open() => state.outputs.get(call_id).cloned(),
                            None => None,
                        },
                        is_error: result.as_ref().is_some_and(|r| r.is_error),
                        pending: result.is_none(),
                    };
                    let at_ms = state.times.get(event_id).copied().unwrap_or(now);
                    let files = if category == ToolCategory::Edit {
                        let files = self.step_files(input, base, snapshot_turn.as_deref());
                        edited.extend(files.iter().map(|f| f.path.clone()));
                        files
                    } else {
                        Vec::new()
                    };
                    slot.get_or_insert(items.len());
                    run.push(StepSource {
                        event_id: *event_id,
                        at_ms,
                        end_ms: result.as_ref().map(|r| r.at_ms),
                        body: StepBody::Tool {
                            call,
                            input: input.clone(),
                            files,
                        },
                    });
                    // The call's MCP App, right below it. A server that is broken fails every
                    // call alike: only the first says so.
                    let app = self.apps.view(call_id).filter(|(app, _)| match app {
                        AppSurfaceView::Unavailable { message } => {
                            let server = mcp_tool_parts(name).map(|(server, _)| server);
                            app_failures.insert((server, message.clone()))
                        }
                        AppSurfaceView::Loading | AppSurfaceView::Ready { .. } => true,
                    });
                    if app.is_some() && zen && !waits(call_id) {
                        hidden.cards += 1;
                        hidden.mark(items.len());
                        // What was answered stays.
                        let who = mcp_tool_parts(name).map_or_else(
                            || "The app".to_owned(),
                            |(server, tool)| format!("The {tool} app ({server})"),
                        );
                        self.push_asks(&mut items, call_id, &who);
                    } else if let Some((app, outbox)) = app {
                        let label = mcp_tool_parts(name).map_or_else(
                            || format!("App: {name}"),
                            |(server, tool)| format!("App: {tool} ({server})"),
                        );
                        items.push(TurnItemView::App {
                            id: call_id.clone(),
                            label,
                            state: app,
                            outbox,
                            fullscreen: self.apps.fullscreen() == Some(call_id.as_str()),
                        });
                        let who = mcp_tool_parts(name).map_or_else(
                            || "The app".to_owned(),
                            |(server, tool)| format!("The {tool} app ({server})"),
                        );
                        self.push_asks(&mut items, call_id, &who);
                    }
                }
                Item::Denied { tool, message, .. } => items.push(TurnItemView::PermissionDenied {
                    tool: tool.clone(),
                    tool_label: tool_label(tool),
                    message: message.clone(),
                }),
                Item::Warning { message, .. } => items.push(TurnItemView::Warning {
                    message: message.clone(),
                }),
                Item::McpSkipped {
                    servers,
                    repository_id,
                    ..
                } => {
                    if let Some(view) = self.mcp_skipped_view(&turn.id, servers, *repository_id) {
                        items.push(view);
                    }
                }
                Item::Permission {
                    event_id,
                    request_id,
                    tool,
                    input,
                    description,
                    blocked_path,
                    resolution,
                    in_flight,
                } => {
                    let summary = permission_summary(tool, input, description.as_deref(), base);
                    let outcome = match (resolution, turn.status) {
                        (Some(r), _) => Some((permission_outcome(r), permission_message(r))),
                        (None, TurnStatus::Cancelled) => Some((PermissionOutcome::Cancelled, None)),
                        (None, status) if status.is_settled() => {
                            Some((PermissionOutcome::Interrupted, None))
                        }
                        (None, _) => None,
                    };
                    items.push(match outcome {
                        Some((outcome, message)) => {
                            let summary =
                                clip(summary.lines().next().unwrap_or_default(), SUMMARY_MAX);
                            let id = format!("permission-{event_id}");
                            // "Always allow" answers `Allowed` and saves a rule: the thread's rule
                            // that covers this request says which scope was picked.
                            let rule = (outcome == PermissionOutcome::Allowed)
                                .then_some(self.session.as_ref())
                                .flatten()
                                .and_then(|s| {
                                    s.allowed.iter().find(|r| {
                                        r.spec.matches(tool, input, blocked_path.as_deref())
                                    })
                                })
                                .map(|rule| {
                                    // A rule on an MCP or custom tool starts with its raw name.
                                    let subject = rule.subject();
                                    subject.strip_prefix(tool.as_str()).map_or_else(
                                        || subject.clone(),
                                        |rest| format!("{}{rest}", tool_label(tool)),
                                    )
                                });
                            let automation = (outcome == PermissionOutcome::Allowed)
                                .then(|| self.automation_grants.get(&(turn.id, request_id.clone())))
                                .flatten()
                                .cloned();
                            TurnItemView::PermissionResolved {
                                line: match &automation {
                                    Some(granted) => format!(
                                        "Allowed {} on every run of {}",
                                        granted.entry, granted.automation_name
                                    ),
                                    None => resolved_line(
                                        outcome,
                                        &asked_line(tool, &summary),
                                        message.as_deref(),
                                        rule.as_deref(),
                                    ),
                                },
                                automation,
                                open: self.open_cards.contains(&id),
                                id,
                                tool: tool.clone(),
                                tool_label: tool_label(tool),
                                summary,
                                outcome,
                                message,
                            }
                        }
                        None => TurnItemView::PermissionPrompt {
                            request_id: request_id.clone(),
                            tool: tool.clone(),
                            summary,
                            input: if input.is_null() {
                                String::new()
                            } else {
                                clip(
                                    &serde_json::to_string_pretty(input).unwrap_or_default(),
                                    TOOL_TEXT_MAX,
                                )
                            },
                            reason: description.clone(),
                            blocked_path: blocked_path.clone(),
                            in_flight: *in_flight,
                            can_respond: self.online
                                && turn.status == TurnStatus::Running
                                && !*in_flight,
                            card: {
                                let card = permission_card(
                                    tool,
                                    input,
                                    description.as_deref(),
                                    blocked_path.as_deref(),
                                    state.times.get(event_id).map(|at| now - at),
                                );
                                let card = match self.push_hooks.get(&(turn.id, request_id.clone()))
                                {
                                    Some(hooks) => with_push_hooks(card, hooks),
                                    None => card,
                                };
                                let card = match self.repository_offer(turn.id, request_id) {
                                    Some(offer) => with_repository(card, offer),
                                    None => card,
                                };
                                match self.automation_offer(turn.id, request_id) {
                                    Some(offer) => with_automation(card, offer),
                                    None => card,
                                }
                            },
                        },
                    });
                }
                Item::Question {
                    event_id,
                    request_id,
                    questions,
                    answer,
                    in_flight,
                } => {
                    let outcome = match (answer, turn.status) {
                        (Some(a), _) => Some(question_outcome(a)),
                        (None, TurnStatus::Cancelled) => Some(QuestionOutcome::Cancelled),
                        (None, status) if status.is_settled() => Some(QuestionOutcome::Interrupted),
                        (None, _) => None,
                    };
                    items.push(match outcome {
                        Some(outcome) => {
                            let answers = answer.as_ref().and_then(|a| a.answers.as_ref());
                            let files = answer.as_ref().and_then(|a| a.files.as_ref());
                            let replies: Vec<QuestionReply> = questions
                                .iter()
                                .map(|q| QuestionReply {
                                    question: q.question.clone(),
                                    answer: answers
                                        .and_then(|a| a.get(&q.question))
                                        .cloned()
                                        .unwrap_or_default(),
                                    files: files
                                        .and_then(|f| f.get(&q.question))
                                        .into_iter()
                                        .flatten()
                                        .map(|a| self.attachment_view(a))
                                        .collect(),
                                })
                                .collect();
                            let id = format!("question-{event_id}");
                            TurnItemView::QuestionResolved {
                                line: question_line(&replies, outcome),
                                open: self.open_cards.contains(&id),
                                id,
                                replies,
                                outcome,
                            }
                        }
                        None => TurnItemView::QuestionPrompt {
                            request_id: request_id.clone(),
                            questions: question_views(questions),
                            in_flight: *in_flight,
                            can_respond: self.online
                                && turn.status == TurnStatus::Running
                                && !*in_flight,
                            card: question_card(
                                questions.len(),
                                state.times.get(event_id).map(|at| now - at),
                            ),
                        },
                    });
                }
                Item::Secret {
                    event_id,
                    request_id,
                    ask,
                    outcome,
                    in_flight,
                } => {
                    let over = turn.status.is_settled().then_some(SecretOutcome::Canceled);
                    let asked_at = state.times.get(event_id).copied();
                    items.push(match outcome.clone().or(over) {
                        Some(outcome) => resolved_secret(
                            format!("secret-{event_id}"),
                            ask,
                            &outcome,
                            self.session.as_ref().map(|s| s.secrets.as_slice()),
                            asked_at.map_or(0, |at| now - at),
                            self.online,
                        ),
                        None => TurnItemView::SecretPrompt {
                            request_id: request_id.clone(),
                            in_flight: *in_flight,
                            can_respond: self.online
                                && turn.status == TurnStatus::Running
                                && !*in_flight,
                            card: secret_card(
                                ask,
                                asked_at.map(|at| now - at),
                                if self.online {
                                    self.secret_problems
                                        .get(&(turn.id, request_id.clone()))
                                        .map(String::as_str)
                                } else {
                                    Some(SECRET_OFFLINE)
                                },
                            ),
                        },
                    });
                }
                Item::Steered {
                    text, attachments, ..
                } => steered.push((
                    slot.is_some(),
                    SteeredView {
                        before: u32::try_from(items.len()).unwrap_or(u32::MAX),
                        prompt: text.clone(),
                        prompt_segments: prompt_segments(text),
                        attachments: attachments
                            .iter()
                            .map(|a| self.attachment_view(a))
                            .collect(),
                    },
                )),
                Item::Finished { .. } => {}
                Item::Child { started, .. } if zen && !child_waits(started.child_chat_id) => {
                    hidden.cards += 1;
                    hidden.mark(items.len());
                }
                Item::Subagent { started, .. } if zen && !child_waits(started.child_chat_id) => {
                    hidden.cards += 1;
                    hidden.mark(items.len());
                }
                Item::Child { started, .. } => items.push(TurnItemView::Child {
                    chat_id: started.child_chat_id.to_string(),
                    title: started.title.clone(),
                    detail: child_detail(started),
                }),
                Item::Subagent { started, ended, .. } => items.push(TurnItemView::Subagent {
                    chat_id: started.child_chat_id.to_string(),
                    title: started.title.clone(),
                    detail: subagent_detail(ended.as_ref()),
                }),
                Item::ChildAsk {
                    child_chat_id,
                    child_title,
                    child_turn_id,
                    request_id,
                    tool,
                    secret,
                    summary,
                    outcome,
                    in_flight,
                    ..
                } => items.push(TurnItemView::ChildAsk {
                    child_chat_id: child_chat_id.to_string(),
                    child_title: child_title.clone(),
                    child_turn_id: child_turn_id.to_string(),
                    request_id: request_id.clone(),
                    label: match tool {
                        Some(tool) => format!("{child_title} asks to use {}", tool_label(tool)),
                        None if *secret => format!("{child_title} asks for a secret"),
                        None => format!("{child_title} asks a question"),
                    },
                    tool_name: tool
                        .as_ref()
                        .filter(|tool| tool_label(tool) != **tool)
                        .cloned()
                        .unwrap_or_default(),
                    summary: clip(summary.lines().next().unwrap_or_default(), SUMMARY_MAX),
                    is_question: tool.is_none(),
                    outcome: outcome.clone(),
                    in_flight: *in_flight,
                    can_respond: self.online && tool.is_some() && outcome.is_none() && !*in_flight,
                }),
            }
        }
        let finished = state.finished();
        let cost = finished.and_then(|(_, cost, _)| cost).or(turn.cost_usd);
        if let Some(slot) = slot {
            let cost = cost.map(drawer::cost);
            let before = items.len();
            self.insert_activity(state, run, slot, &mut items, cost, &mut hidden);
            // The line went in above the messages that came after it began.
            if items.len() > before {
                for (after, message) in &mut steered {
                    if *after && message.before as usize >= slot {
                        message.before += 1;
                    }
                }
            }
        }
        let agent_turns = finished.and_then(|(_, _, turns)| turns);
        let usage = (cost.is_some() || agent_turns.is_some()).then(|| {
            let cost_label = cost.map(drawer::cost);
            let steps = agent_turns.map(|n| format!("{n} step{}", if n == 1 { "" } else { "s" }));
            UsageView {
                label: [cost_label.clone(), steps]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · "),
                cost_label,
                cost_usd: cost,
                agent_turns,
            }
        });
        let usage_limit = match finished.map(|(outcome, ..)| outcome) {
            Some(ChatRunOutcome::UsageLimited { resets_at, .. })
                if !self.archived() && self.is_latest_settled(state) =>
            {
                Some(self.usage_limit_card(*resets_at).view())
            }
            _ => None,
        };
        let failure = match finished.map(|(outcome, ..)| outcome) {
            Some(ChatRunOutcome::Error { message }) => Some(message.clone()),
            Some(ChatRunOutcome::UsageLimited { window, .. }) => Some(match window {
                Some(window) => format!("Usage limit reached ({window})"),
                None => "Usage limit reached".to_owned(),
            }),
            _ => None,
        }
        .or_else(|| match turn.status {
            TurnStatus::Failed => Some(
                turn.outcome
                    .clone()
                    .unwrap_or_else(|| "The turn failed".to_owned()),
            ),
            TurnStatus::Interrupted => {
                Some("The daemon stopped while this ran. Retry to run it again.".to_owned())
            }
            _ => None,
        });
        let can_retry = self.can_retry(state);
        let marker = turn.kind == ChatTurnKind::RewindMarker;
        let rewind_block = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.has_open_turn() || self.turns.iter().any(TurnState::is_waiting) {
            Some("Wait for the running turn to finish, or stop it".to_owned())
        } else {
            None
        };
        let prompt = if self.is_compaction_turn(turn.seq) {
            format!("/{}", SessionCommand::Compact.slash_name())
        } else {
            turn.prompt.clone()
        };
        let changes_link = snapshot_turn
            .clone()
            .filter(|_| !state.is_open() && !edited.is_empty())
            .map(|turn_id| TurnChangesLinkView {
                label: format!(
                    "View changes ({})",
                    crate::common::count_of(
                        u32::try_from(edited.len()).unwrap_or(u32::MAX),
                        "file",
                        "files"
                    )
                ),
                base: crate::chat_changes::ChangesBaseChoice::Turn { turn_id },
            });
        let view = TurnView {
            changes_link,
            hidden: None,
            billed_account: turn.agent_account.as_ref().map(AgentAccountRecord::label),
            id: turn.id.to_string(),
            seq: turn.seq,
            prompt_segments: prompt_segments(&prompt),
            prompt,
            status_label: status_label.to_owned(),
            tone,
            is_running: state.is_open(),
            items,
            streaming: state
                .partial
                .as_deref()
                .filter(|p| !p.is_empty() && !zen)
                .map(ot_markdown::parse_for_view),
            usage,
            failure,
            usage_limit,
            can_retry,
            retry_disabled_reason: (matches!(
                turn.status,
                TurnStatus::Failed | TurnStatus::Interrupted
            ) && !can_retry
                && !self.online)
                .then(|| OFFLINE_REASON.to_owned()),
            created_at_ms: turn.created_at.0,
            divider: None,
            is_rewind_marker: marker,
            goal_label: turn.goal_step.map(goal::turn_label).or_else(|| {
                (turn.app_sent && turn.prompt == ot_client::domain::RESTART_RESUME_PROMPT)
                    .then(|| "Resumed after restart".to_owned())
            }),
            edit_label: if marker || turn.app_sent || self.is_compaction_turn(turn.seq) {
                String::new()
            } else {
                "Edit from here".to_owned()
            },
            time_label: when_label(self.clock.now_ms(), turn.created_at.0, self.utc_offset_secs),
            rewind_label: if marker {
                "Undo this rewind"
            } else {
                "Rewind to here"
            }
            .to_owned(),
            rewind_hint: if marker {
                "Put the thread back to how it was before the rewind"
            } else {
                "Rewind the thread to before this message"
            }
            .to_owned(),
            copy_label: "Copy".to_owned(),
            can_rewind: rewind_block.is_none(),
            rewind_disabled_reason: rewind_block,
            attachments: turn
                .attachments
                .iter()
                .map(|a| self.attachment_view(a))
                .collect(),
            steered: steered.into_iter().map(|(_, message)| message).collect(),
        };
        (view, hidden)
    }

    /// A sent file as the transcript draws it.
    fn attachment_view(&self, a: &Attachment) -> TurnAttachmentView {
        let state = self.images.get(&a.id).copied().flatten();
        TurnAttachmentView {
            id: a.id.to_string(),
            file_name: a.file_name.clone(),
            mime: a.mime.as_str().to_owned(),
            kind: AttachmentKind::of(a.mime),
            size_label: crate::attachments::size_label(a.byte_size),
            loaded: state == Some(true),
            failed: state == Some(false),
        }
    }

    /// What the rewind picker is about: the message it goes back to before, and what comes after.
    fn rewind_subject(&self) -> Option<RewindSubject> {
        let id = self.rewind.turn_id()?;
        let target = self.turns.iter().find(|t| t.turn.id == id)?;
        let from = target.turn.seq;
        let later = || self.turns.iter().filter(|t| t.turn.seq >= from);
        let queued = later().filter(|t| t.is_waiting()).count();
        let turns = later()
            .filter(|t| !t.is_waiting() && t.turn.kind != ChatTurnKind::RewindMarker)
            .count();
        Some(RewindSubject {
            prompt: target.turn.prompt.clone(),
            is_marker: target.turn.kind == ChatTurnKind::RewindMarker,
            at_ms: target.turn.created_at.0,
            turns: u32::try_from(turns).unwrap_or(u32::MAX),
            queued: u32::try_from(queued).unwrap_or(u32::MAX),
            now_ms: self.clock.now_ms(),
            utc_offset_secs: self.utc_offset_secs,
        })
    }

    /// The pull request the chat's agent opened: the one otd recorded on the chat, else (for a
    /// chat from before otd recorded them) the last pull request link in the agent's loaded
    /// messages, newest turn first.
    #[must_use]
    pub fn pr_url(&self) -> Option<String> {
        if let Some(url) = self
            .chat
            .as_ref()
            .and_then(|chat| chat.first_pull_request_url().map(str::to_owned))
        {
            return Some(url);
        }
        self.turns.iter().rev().find_map(|turn| {
            turn.items.iter().rev().find_map(|item| match item {
                Item::Text { doc, .. } => chat_ref::last_pr_url_in(doc),
                _ => None,
            })
        })
    }

    /// The conversation as a UI draws it. `list_title` is the sidebar's current title for the
    /// chat (a rename shows at once); `composer` is the composer's view.
    #[must_use]
    pub fn view(&self, list_title: Option<&str>, mut composer: ComposerView) -> ChatView {
        let native_subagent = self
            .chat
            .as_ref()
            .filter(|chat| chat.native_subagent)
            .map(|chat| NativeSubagentBarView {
                message: NATIVE_SUBAGENT_BAR_TEXT.to_owned(),
                action_label: "Open the thread that started it".to_owned(),
                parent_chat_id: chat.parent_chat_id.map(|id| id.to_string()),
            });
        // Whatever its parent is (archived with it, say), a subagent's thread is only read.
        let archived = (self.archived() && native_subagent.is_none()).then(|| ArchivedBarView {
            message: ARCHIVED_BAR_TEXT.to_owned(),
            action_label: "Unarchive".to_owned(),
        });
        let continued = self
            .continue_on
            .bar()
            .filter(|_| native_subagent.is_none() && archived.is_none());
        let history_only = self
            .chat
            .as_ref()
            .and_then(|chat| chat.imported.as_ref())
            .and_then(|imported| imported.history_reason)
            .map(HistoryOnlyBarView::of)
            .filter(|_| native_subagent.is_none() && archived.is_none() && continued.is_none());
        if let Some(bar) = &continued {
            composer.can_send = false;
            composer.can_edit = false;
            composer.send_disabled_reason = Some(bar.message.clone());
            composer.error = None;
        } else if let Some(bar) = &history_only {
            composer.can_send = false;
            composer.can_edit = false;
            composer.send_disabled_reason = Some(bar.message.clone());
            composer.error = None;
        } else if native_subagent.is_some() {
            composer.can_send = false;
            composer.can_edit = false;
            composer.send_disabled_reason = Some(NATIVE_SUBAGENT_BAR_TEXT.to_owned());
            composer.error = None;
        } else if archived.is_some() {
            composer.can_send = false;
            composer.can_edit = false;
            composer.send_disabled_reason = Some(ARCHIVED_BAR_TEXT.to_owned());
            composer.error = None;
        } else if self.turns.iter().any(TurnState::has_pending_request) {
            composer.mark_waiting_on_request();
        }
        let (phase, phase_label) = self.phase();
        let title = list_title
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.chat
                    .as_ref()
                    .map(|c| c.title.clone())
                    .filter(|t| !t.trim().is_empty())
            })
            .unwrap_or_else(|| "New thread".to_owned());
        let mut queued: Vec<QueuedTurnView> = self
            .turns
            .iter()
            .filter(|t| t.is_waiting())
            .enumerate()
            .map(|(index, t)| QueuedTurnView {
                id: t.turn.id.to_string(),
                number: u32::try_from(index + 1).unwrap_or(u32::MAX),
                prompt: t.turn.prompt.clone(),
                sends_label: if t.turn.steering {
                    "Sending into this turn"
                } else if self.has_open_turn() {
                    "Sends after this turn"
                } else {
                    "Paused"
                }
                .to_owned(),
                can_edit: self.online && !t.turn.steering,
                can_remove: self.online && !t.turn.steering,
                can_send_now: self.online && !t.turn.steering,
                can_steer: self.steer_blocker(&t.turn, &composer).is_none(),
                steer_label: "Steer".to_owned(),
                steer_hint: self
                    .steer_blocker(&t.turn, &composer)
                    .unwrap_or_else(|| "Steer into this turn".to_owned()),
                disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
                edit_label: "Edit".to_owned(),
                remove_label: "Remove".to_owned(),
                send_now_label: "Send now".to_owned(),
                edit_hint: "Edit this message".to_owned(),
                remove_hint: "Remove it from the queue".to_owned(),
                send_now_hint: "Stop the running turn and send this next".to_owned(),
            })
            .collect();
        // The keys act on these two rows, so their tooltips name them.
        if let Some(oldest) = queued.iter_mut().find(|row| row.can_steer) {
            oldest.steer_hint.push_str(" (⇧⌘S)");
        }
        if let Some(latest) = queued.iter_mut().rev().find(|row| row.can_edit) {
            latest.edit_hint.push_str(" (⇧⌘E)");
        }
        let queue_note = (!queued.is_empty() && !self.has_open_turn()).then(|| {
            "Queued messages are paused: send a message or choose Send now to continue".to_owned()
        });
        let queue_header = (!queued.is_empty()).then(|| QueueHeaderView {
            title: "Queued".to_owned(),
            count: queued.len().to_string(),
            summary: if self.has_open_turn() {
                "sent in order when this turn ends".to_owned()
            } else {
                "paused".to_owned()
            },
        });
        let can_stop = self.online && self.can_stop();
        let mut thread: Vec<TurnView> = self
            .turns
            .iter()
            .filter(|t| !t.is_waiting())
            .map(|t| self.turn_view(t))
            .collect();
        let seqs: Vec<i64> = thread.iter().map(|t| t.seq).collect();
        let (dividers, trailing_divider) = place_dividers(&self.agent_sessions, &seqs);
        for (turn, divider) in thread.iter_mut().zip(dividers) {
            turn.divider = divider;
        }
        let empty_message = (thread.is_empty() && queued.is_empty() && !self.loading).then(|| {
            if self.chat_id.is_none() {
                "What would you like to work on?".to_owned()
            } else if self.loaded {
                "No messages yet".to_owned()
            } else {
                "Loading…".to_owned()
            }
        });
        let linked_issues = self.linked_issue_chips();
        let thread_status = self.thread_status();
        let stop_disabled_reason =
            (!self.online && self.open_turn().is_some()).then(|| OFFLINE_REASON.to_owned());
        // The strip says what the agent is doing from every step, whatever the thread hides.
        let working = self
            .open_turn()
            .map(|open| self.turn_view_in(open, ActivityVisibility::ShowAll).0);
        let status_strip = status_strip::build(&status_strip::StripInput {
            phase,
            phase_label: &phase_label,
            status: thread_status,
            group: working.as_ref().or_else(|| thread.last()).and_then(|turn| {
                turn.items.iter().rev().find_map(|item| match item {
                    TurnItemView::Activity { group } => Some(group),
                    _ => None,
                })
            }),
            started_ms: self
                .open_turn()
                .map(|open| open.turn.started_at.unwrap_or(open.turn.created_at).0),
            now_ms: self.clock.now_ms(),
            can_stop,
            stop_disabled_reason: stop_disabled_reason.as_deref(),
            announcement: self.announcer.text(),
        });
        ChatView {
            agent_feedback: Vec::new(),
            missing: None,
            side_chat_of: None,
            add_to_chat: None,
            archived,
            native_subagent,
            history_only,
            snoozed: None,
            chat_id: self.chat_id.map(|id| id.to_string()),
            title,
            is_new: self.chat_id.is_none(),
            turns: thread,
            queued,
            queue_note,
            queue_header,
            phase,
            phase_label,
            loading: self.loading,
            can_load_earlier: self.earlier.is_some() && self.online && !self.loading_earlier,
            loading_earlier: self.loading_earlier,
            can_stop,
            stop_disabled_reason,
            status_strip,
            stale: !self.online && self.chat_id.is_some(),
            empty_message,
            banner: self.error.clone(),
            banner_tone: Tone::Danger,
            composer,
            copy_actions: self
                .chat_id
                .map(|id| chat_ref::copy_actions(&id, self.pr_url().as_deref()))
                .unwrap_or_default(),
            drawer: self.session.as_ref().map(|s| DrawerView {
                agents: drawer::agents(&self.children),
                ..drawer::build(s, self.clock.now_ms(), self.home.as_deref())
            }),
            drawer_open: false,
            focus_composer: 0,
            can_cite: false,
            open_link: self.apps.link(),
            trailing_divider,
            goal: self
                .goal
                .as_ref()
                .map(|goal| goal::view(goal, self.goal_open, self.online && !self.goal_busy)),
            edit_undo: self.undo_edit.map(|hidden| EditUndoView {
                label: crate::common::count_of(hidden, "turn hidden", "turns hidden"),
                action_label: "Undo".to_owned(),
                enabled: self.online && !self.undoing && !self.has_open_turn(),
            }),
            action_runs: self
                .action_runs
                .iter()
                .map(|run| ActionRunNoteView {
                    after_turn_id: run.after_turn.clone(),
                    label: format!("Ran {}", run.name),
                    command: run.command.clone(),
                    time_label: when_label(self.clock.now_ms(), run.at_ms, self.utc_offset_secs),
                })
                .collect(),
            session_actions: self.session_actions(),
            linked_issues_hint: linked_issues_hint(&linked_issues),
            linked_issues,
            removed_captures: self.removed_captures.clone(),
            changes: {
                let mut changes = self.changes.view_with(&|id| {
                    self.turns
                        .iter()
                        .find(|t| t.turn.id.to_string() == id)
                        .map(|t| t.turn.seq)
                });
                changes.files.turn_running(self.has_open_turn());
                changes
            },
            browser: crate::browser_pane::BrowserPaneView::default(),
            devices: crate::devices_pane::DevicesPaneView::default(),
            agent_tabs: crate::agent_preview::AgentTabsView::default(),
            rewind: self.rewind.view(self.rewind_subject().as_ref()),
            attach_visual: self.attach_visual.view(),
            continue_on: self.continue_on.view(),
            continued: self.continue_on.bar(),
            can_continue_on: self.continue_on.available(self.can_continue_on_now()),
            thread_repositories: self.thread_repositories_view(&Catalog::default(), &[], None),
            worktree_prompts: self.worktree_prompts(),
            status: thread_status.map(|status| status.view(self.clock.now_ms())),
            toolbar: RouteToolbarView::default(),
            strip_visible: false,
            new_thread: None,
            find: self.find_view(),
        }
    }

    /// Where the thread stands: a prompt or question waiting on the user (its own, or a delegated
    /// agent's) outranks a running turn; with no turn open, the latest one's end.
    fn thread_status(&self) -> Option<ThreadStatus> {
        self.chat_id?;
        if self.archived() {
            return Some(ThreadStatus::Archived);
        }
        if let Some(open) = self.open_turn() {
            let waiting_since = open
                .items
                .iter()
                .filter(|item| {
                    matches!(
                        item,
                        Item::Permission {
                            resolution: None,
                            ..
                        } | Item::Question { answer: None, .. }
                            | Item::Secret { outcome: None, .. }
                    )
                })
                .filter_map(|item| open.times.get(&item.event_id()).copied())
                .min();
            let child_waiting = self.children.iter().any(|c| c.state == ChildState::Waiting);
            let asking = open.items.iter().any(|item| {
                matches!(
                    item,
                    Item::Permission {
                        resolution: None,
                        ..
                    } | Item::Question { answer: None, .. }
                        | Item::Secret { outcome: None, .. }
                )
            });
            if asking || child_waiting {
                return Some(ThreadStatus::NeedsYou {
                    since_ms: waiting_since,
                });
            }
            let started = open.turn.started_at.unwrap_or(open.turn.created_at);
            return Some(ThreadStatus::Working {
                since_ms: started.0,
            });
        }
        let last = self.turns.iter().rev().find(|t| !t.is_waiting())?;
        Some(match last.turn.status {
            TurnStatus::Completed => ThreadStatus::Done,
            TurnStatus::Failed | TurnStatus::Interrupted => ThreadStatus::Failed,
            TurnStatus::Cancelled => ThreadStatus::Stopped,
            TurnStatus::Queued | TurnStatus::Running => return None,
        })
    }

    /// The thread's repositories, with what the app knows of repositories and checkouts. `chat`
    /// is the sidebar's row when it is fresher than this conversation's.
    pub(crate) fn thread_repositories_view(
        &self,
        catalog: &Catalog,
        checkouts: &[ot_client::domain::Checkout],
        chat: Option<&Chat>,
    ) -> ThreadRepositoriesView {
        self.thread_repositories
            .view(&thread_repositories::Context {
                chat: chat.or(self.chat.as_ref()),
                catalog,
                checkouts,
            })
    }

    /// The worktree create commands and setup lists the thread said are not approved, newest warning per
    /// repository, minus the approved and dismissed ones. The warning carries the repository as
    /// data (`unapproved_create`), so nothing here reads the message.
    fn worktree_prompts(&self) -> Vec<WorktreePromptView> {
        let mut prompts: Vec<WorktreePromptView> = Vec::new();
        for item in self.turns.iter().flat_map(|t| &t.items) {
            let Item::Warning {
                message,
                unapproved_create: Some(repository_id),
                ..
            } = item
            else {
                continue;
            };
            if self.approved.contains(repository_id) || self.dismissed.contains(repository_id) {
                continue;
            }
            let prompt = WorktreePromptView {
                repository_id: repository_id.to_string(),
                repository_name: String::new(),
                message: message.clone(),
                action_label: "Review and approve".to_owned(),
                dismiss_label: "Not now".to_owned(),
            };
            match prompts
                .iter_mut()
                .find(|p| p.repository_id == prompt.repository_id)
            {
                Some(existing) => *existing = prompt,
                None => prompts.push(prompt),
            }
        }
        prompts
    }
}

impl QuestionOutcome {
    /// Words for it, as a settled child question shows them.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Answered => "Answered",
            Self::Declined => "Declined",
            Self::Cancelled => "Stopped",
            Self::Interrupted => "Interrupted",
            Self::Unanswered => "Nobody answered",
        }
    }
}

impl PermissionOutcome {
    /// Words for it, as a settled child prompt shows them.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Allowed => "Allowed",
            Self::AllowedByRule => "Allowed by rule",
            Self::AllowedByAutomation => "Allowed by the automation",
            Self::AllowedByRepositoryRule => "Allowed by a rule for this repository",
            Self::Denied => "Denied",
            Self::Cancelled => "Stopped",
            Self::Interrupted => "Interrupted",
            Self::Unanswered => "Refused, nobody answered",
        }
    }
}

/// A subagent card's second line: running, or how it ended and the tool calls it made.
fn subagent_detail(ended: Option<&SubagentEnded>) -> String {
    let Some(done) = ended else {
        return "Running".to_owned();
    };
    let steps = match done.steps {
        0 => String::new(),
        1 => " \u{b7} 1 step".to_owned(),
        n => format!(" \u{b7} {n} steps"),
    };
    format!("{}{steps}", done.state.label())
}

/// The child card's second line: driver, model and where it works.
fn child_detail(started: &ChildStarted) -> String {
    let mut parts = vec![started.driver.clone()];
    if let Some(model) = &started.model {
        parts.push(model.clone());
    }
    parts.push(match &started.target {
        DelegateTarget::SameCheckout => "this checkout".to_owned(),
        DelegateTarget::NewWorktree {
            branch: Some(branch),
            ..
        } => format!("new worktree ({branch})"),
        DelegateTarget::NewWorktree { branch: None, .. } => "new worktree".to_owned(),
        DelegateTarget::Machine { machine } => format!("on {machine}"),
    });
    parts.join(" · ")
}

fn question_outcome(answered: &Answered) -> QuestionOutcome {
    match (answered.by, &answered.answers) {
        (PermissionResolvedBy::Cancel, _) => QuestionOutcome::Cancelled,
        (PermissionResolvedBy::Interrupted, _) => QuestionOutcome::Interrupted,
        (PermissionResolvedBy::Unanswered, _) => QuestionOutcome::Unanswered,
        (
            PermissionResolvedBy::User
            | PermissionResolvedBy::Rule
            | PermissionResolvedBy::RepositoryRule
            | PermissionResolvedBy::Automation,
            Some(_),
        ) => QuestionOutcome::Answered,
        (
            PermissionResolvedBy::User
            | PermissionResolvedBy::Rule
            | PermissionResolvedBy::RepositoryRule
            | PermissionResolvedBy::Automation,
            None,
        ) => QuestionOutcome::Declined,
    }
}

/// The questions of one card, their options numbered across the card.
fn question_views(questions: &[Question]) -> Vec<QuestionView> {
    let mut number = 0usize;
    questions
        .iter()
        .map(|question| QuestionView {
            question: question.question.clone(),
            header: question.header.clone(),
            options: question
                .options
                .iter()
                .map(|o| {
                    let key_hint = option_key(number);
                    number += 1;
                    QuestionOptionView {
                        label: o.label.clone(),
                        description: o.description.clone(),
                        key_hint,
                    }
                })
                .collect(),
            multi_select: question.multi_select,
            files: Vec::new(),
            file_error: None,
        })
        .collect()
}

/// `answers` trimmed, or `None` when one is blank and has no file (every question needs an
/// answer). A question answered with files alone gets an empty one.
fn clean_answers(
    mut answers: QuestionAnswers,
    attachments: &QuestionAttachments,
) -> Option<QuestionAnswers> {
    for question in attachments.keys() {
        answers.entry(question.clone()).or_default();
    }
    answers
        .into_iter()
        .map(|(question, answer)| {
            let answer = answer.trim().to_owned();
            (!answer.is_empty() || attachments.contains_key(&question))
                .then_some((question, answer))
        })
        .collect::<Option<QuestionAnswers>>()
        .filter(|answers| !answers.is_empty())
}

/// Send `text`, which an MCP App posted as the user, as the chat's next prompt, with the chat's
/// last settings.
fn app_message(chat_id: ChatId, text: String) -> Effect {
    Effect::SendChat {
        token: APP_MESSAGE_TOKEN,
        chat_id: Some(chat_id),
        prompt: text,
        driver: None,
        settings: TurnSettings::default(),
        attachments: Vec::new(),
        secrets: Vec::new(),
        environment: None,
    }
}

/// The rule "Allow on every run" sends for scope `scope` of `offer` (its default when none), and
/// the answered line it leaves; none while the choice cannot be made.
fn automation_pick(
    offer: &AutomationGrantOffer,
    scope: Option<usize>,
) -> Option<(RuleSpec, AutomationGrantedView)> {
    if !automation_choice(offer).can_choose {
        return None;
    }
    let index = scope
        .filter(|i| *i < offer.scopes.len())
        .or_else(|| automation_default_scope(offer))?;
    let picked = offer.scopes.get(index)?;
    let name = offer.automation_name.trim();
    Some((
        picked.rule.clone(),
        AutomationGrantedView {
            automation_id: offer.automation_id.to_string(),
            automation_name: if name.is_empty() {
                "this automation".to_owned()
            } else {
                name.to_owned()
            },
            entry: picked.entry.clone(),
            link_label: "Edit automation".to_owned(),
        },
    ))
}

fn permission_outcome(resolution: &Resolution) -> PermissionOutcome {
    match (resolution.by, &resolution.answer) {
        (PermissionResolvedBy::Cancel, _) => PermissionOutcome::Cancelled,
        (PermissionResolvedBy::Interrupted, _) => PermissionOutcome::Interrupted,
        (PermissionResolvedBy::Unanswered, _) => PermissionOutcome::Unanswered,
        (PermissionResolvedBy::Rule, PermissionAnswer::Allow) => PermissionOutcome::AllowedByRule,
        (PermissionResolvedBy::RepositoryRule, PermissionAnswer::Allow) => {
            PermissionOutcome::AllowedByRepositoryRule
        }
        (PermissionResolvedBy::Automation, PermissionAnswer::Allow) => {
            PermissionOutcome::AllowedByAutomation
        }
        (PermissionResolvedBy::User, PermissionAnswer::Allow) => PermissionOutcome::Allowed,
        (
            PermissionResolvedBy::User
            | PermissionResolvedBy::Rule
            | PermissionResolvedBy::RepositoryRule
            | PermissionResolvedBy::Automation,
            PermissionAnswer::Deny { .. },
        ) => PermissionOutcome::Denied,
    }
}

fn permission_message(resolution: &Resolution) -> Option<String> {
    match (&resolution.answer, resolution.by) {
        (PermissionAnswer::Deny { message }, PermissionResolvedBy::User) => message.clone(),
        _ => None,
    }
}

/// What a permission prompt says the call does, in words.
///
/// `Bash` shows the whole command (the user is approving it, so nothing is cut but length);
/// `Edit`, `Write`, `MultiEdit` and `NotebookEdit` the file, relative to `base` (the chat's working
/// directory) when it is inside; `WebFetch` the URL. Any other tool, or one whose input lacks that
/// field, shows the agent's own `description`, else the input as compact JSON cut to
/// [`PERMISSION_JSON_MAX`] characters.
pub(crate) fn permission_summary(
    tool: &str,
    input: &Value,
    description: Option<&str>,
    base: Option<&str>,
) -> String {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input.get(*key).and_then(Value::as_str))
            .filter(|v| !v.trim().is_empty())
    };
    let named = match tool.to_ascii_lowercase().as_str() {
        "bash" => field(&["command"]).map(|c| clip(c, TOOL_TEXT_MAX)),
        "edit" | "write" | "multiedit" | "notebookedit" => {
            field(&["file_path", "notebook_path", "path"]).map(|p| relative_to(p, base))
        }
        "webfetch" => field(&["url"]).map(str::to_owned),
        _ => None,
    };
    named
        .or_else(|| {
            description
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            clip(
                &serde_json::to_string(input).unwrap_or_default(),
                PERMISSION_JSON_MAX,
            )
        })
}

/// `path` without the leading `base` folder, when it is inside it.
fn relative_to(path: &str, base: Option<&str>) -> String {
    base.map(|b| b.trim_end_matches('/'))
        .filter(|b| !b.is_empty())
        .and_then(|b| path.strip_prefix(b))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn tool_summary(category: ToolCategory, input: &Value) -> String {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input.get(*key).and_then(Value::as_str))
    };
    let named = match category {
        ToolCategory::Command => field(&["command"]),
        ToolCategory::Edit | ToolCategory::Read => field(&["file_path", "path", "notebook_path"]),
        ToolCategory::Search => field(&["pattern", "query", "path"]),
        ToolCategory::Web => field(&["url", "query"]),
        // Codex's `spawn_agent`: the subagent's name, not how much history it was given.
        ToolCategory::Other => field(&["task_name"]),
    };
    let any = || {
        input
            .as_object()
            .and_then(|map| map.values().find_map(Value::as_str))
    };
    // Codex's changes and a patch hold their paths deeper.
    let several = (named.is_none() && category == ToolCategory::Edit)
        .then(|| step_diff::edited_paths(input))
        .and_then(|paths| {
            let (first, rest) = paths.split_first()?;
            Some(match rest.len() {
                0 => first.clone(),
                more => format!("{first} +{more} more"),
            })
        });
    let text = named
        .or(several.as_deref())
        .or_else(any)
        .unwrap_or_default();
    clip(text.lines().next().unwrap_or_default(), SUMMARY_MAX)
}

/// What a settled card's line says was asked: the summary, which for a command, file or address says
/// it all, after the tool's name for any other tool ("Register plan run (openthrottle) · {…}").
fn asked_line(tool: &str, summary: &str) -> String {
    if ToolCategory::of_tool(tool) != ToolCategory::Other {
        return summary.to_owned();
    }
    let label = tool_label(tool);
    if summary.is_empty() {
        label
    } else {
        format!("{label} \u{b7} {summary}")
    }
}

/// A settled permission card in one line, as the transcript keeps it: "Allowed once: cargo
/// test", "Always allowed cargo test * in this thread", or "Denied" with the user's reason.
fn resolved_line(
    outcome: PermissionOutcome,
    summary: &str,
    message: Option<&str>,
    rule: Option<&str>,
) -> String {
    match (outcome, rule, message) {
        (PermissionOutcome::Allowed, Some(rule), _) => {
            format!("Always allowed {rule} in this thread")
        }
        (PermissionOutcome::Allowed, None, _) => format!("Allowed once: {summary}"),
        (PermissionOutcome::Denied, _, Some(message)) => {
            format!("Denied: \u{201c}{}\u{201d}", clip(message, SUMMARY_MAX))
        }
        _ => format!("{}: {summary}", outcome.label()),
    }
}

/// A resolved question in one line: what was asked and what was answered.
fn question_line(replies: &[QuestionReply], outcome: QuestionOutcome) -> String {
    let Some(first) = replies.first() else {
        return outcome.label().to_owned();
    };
    let more = match replies.len() - 1 {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    let asked = clip(&first.question, SUMMARY_MAX);
    let answer = if first.answer.is_empty() {
        let names: Vec<_> = first.files.iter().map(|f| f.file_name.as_str()).collect();
        names.join(", ")
    } else {
        first.answer.clone()
    };
    match outcome {
        QuestionOutcome::Answered if !answer.is_empty() => {
            format!("{asked} {}{more}", clip(&answer, SUMMARY_MAX))
        }
        _ => format!("{asked} ({}){more}", outcome.label()),
    }
}

/// The caption under the linked-issue chips while any of them waits for the next message.
fn linked_issues_hint(chips: &[LinkedIssueChipView]) -> Option<String> {
    chips
        .iter()
        .any(|chip| !chip.sent)
        .then(|| "Will be sent with your next message".to_owned())
}

/// The kept HTML a finished `show_visual` call's result names (`ot-visual:<id>`): the visual with
/// its local images inlined by ot-mcp. `None` for any other item, and for a visual shown with no
/// local image or before ot-mcp kept one.
fn kept_visual(item: &Item) -> Option<&str> {
    match item {
        Item::Tool {
            name,
            result: Some(result),
            ..
        } if is_visual_tool(name) && !result.is_error => visual_record_ref(&result.output),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use ot_client::domain::{ChatAccess, JobId, UnixMillis};
    use serde_json::json;

    use super::*;
    use crate::chat_list::tests::chat;

    pub(crate) fn turn(chat_id: ChatId, seq: i64, status: TurnStatus, prompt: &str) -> ChatTurn {
        ChatTurn {
            subject: None,
            id: ChatTurnId::new_v7(),
            chat_id,
            seq,
            prompt: prompt.to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("high".to_owned()),
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            status,
            job_id: (status != TurnStatus::Queued).then(JobId::new_v7),
            outcome: None,
            cost_usd: None,
            created_at: UnixMillis(seq * 1000),
            started_at: None,
            finished_at: None,
            cancel_requested_at: None,
            agent_account: None,
            kind: Default::default(),
            attachments: Vec::new(),
            app_sent: false,
            goal_step: None,
            steering: false,
        }
    }

    pub(crate) fn event(id: i64, turn: &ChatTurn, kind: &str, payload: Value) -> ChatEvent {
        ChatEvent {
            id,
            chat_id: turn.chat_id,
            turn_id: Some(turn.id),
            kind: kind.to_owned(),
            payload,
            at: UnixMillis(id),
        }
    }

    pub(super) fn tool_call(
        id: i64,
        turn: &ChatTurn,
        call: &str,
        name: &str,
        input: Value,
    ) -> ChatEvent {
        event(
            id,
            turn,
            "toolCall",
            json!({"kind": "toolCall", "id": call, "name": name, "input": input}),
        )
    }

    pub(super) fn tool_result(id: i64, turn: &ChatTurn, call: &str, output: &str) -> ChatEvent {
        event(
            id,
            turn,
            "toolResult",
            json!({"kind": "toolResult", "id": call, "output": output, "isError": false}),
        )
    }

    pub(super) fn text(id: i64, turn: &ChatTurn, text: &str) -> ChatEvent {
        event(id, turn, "text", json!({"kind": "text", "text": text}))
    }

    pub(super) fn online(chat: &Chat) -> ConversationScreen {
        let mut screen = ConversationScreen::new(Some(chat.id), None);
        screen.set_online(true);
        screen
    }

    pub(super) fn page(
        turns: Vec<(ChatTurn, Vec<ChatEvent>)>,
        earlier: Option<i64>,
        last: i64,
    ) -> ChatTurnsPage {
        ChatTurnsPage {
            undo_edit: None,
            turns: turns
                .into_iter()
                .map(|(turn, events)| ot_client::ChatTurnEvents { turn, events })
                .collect(),
            earlier,
            last_event_id: last,
            agent_sessions: Vec::new(),
            goal: None,
        }
    }

    pub(super) fn open(screen: &mut ConversationScreen, page: ChatTurnsPage) -> Vec<Effect> {
        screen.update(Event::Opened);
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            before: None,
            chat: None,
            page,
        })
    }

    fn view(screen: &ConversationScreen) -> ChatView {
        screen.view(None, ComposerView::default())
    }

    #[test]
    fn recall_goes_through_the_users_own_prompts_newest_first() {
        let chat = chat("Recall", 1, false);
        let mut screen = online(&chat);
        assert_eq!(screen.recall_source(), RecallSource::Loading);
        let turns = ["first", "again", "/compact", "again"]
            .into_iter()
            .zip(1..)
            .map(|(prompt, seq)| {
                let mut turn = turn(chat.id, seq, TurnStatus::Completed, prompt);
                turn.app_sent = prompt == "/compact";
                (turn, Vec::new())
            })
            .collect();
        open(&mut screen, page(turns, Some(1), 0));
        assert_eq!(
            screen.recall_source(),
            RecallSource::Thread {
                prompts: vec!["again".to_owned(), "first".to_owned()],
                has_earlier: true,
            }
        );
    }

    /// The view with every activity group opened: a closed group sends no steps.
    fn opened_view(screen: &mut ConversationScreen) -> ChatView {
        screen.update(Event::ToggleAllActivityGroups);
        view(screen)
    }

    fn stream(screen: &mut ConversationScreen, item: ChatStreamEvent) {
        let generation = screen.stream_generation;
        screen.update(Event::Streamed { generation, item });
    }

    fn started(screen: &mut ConversationScreen) {
        let generation = screen.stream_generation;
        screen.update(Event::StreamStarted { generation });
    }

    #[test]
    fn a_steered_message_keeps_its_place_in_a_reloaded_turn() {
        let chat = chat("Steered", 1, false);
        let turn = turn(chat.id, 1, TurnStatus::Completed, "start");
        let steered = event(
            4,
            &turn,
            "steered",
            json!({"kind": "steered", "messageId": ChatTurnId::new_v7(), "text": "and this", "attachments": []}),
        );
        let events = vec![
            text(1, &turn, "Working."),
            tool_call(2, &turn, "a", "Bash", json!({"command": "ls"})),
            tool_result(3, &turn, "a", "ok"),
            steered,
            text(5, &turn, "Done, with that too."),
        ];
        let mut screen = online(&chat);
        open(&mut screen, page(vec![(turn, events)], None, 5));

        let view = view(&screen);
        let turn = &view.turns[0];
        let [message] = turn.steered.as_slice() else {
            panic!("one steered message: {:?}", turn.steered);
        };
        assert_eq!(message.prompt, "and this");
        // Between what the agent said before it and after it.
        let at = message.before as usize;
        assert!(matches!(turn.items[at - 1], TurnItemView::Activity { .. }));
        assert!(matches!(turn.items[at], TurnItemView::Text { .. }));
        assert_eq!(at, 2);
    }

    #[test]
    fn a_turns_images_are_fetched_once_and_show_when_loaded() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut t1 = turn(chat.id, 1, TurnStatus::Completed, "look");
        let image = |name: &str| ot_client::domain::Attachment {
            id: AttachmentId::new_v7(),
            mime: ot_client::domain::AttachmentMime::Png,
            byte_size: 3,
            file_name: name.to_owned(),
            created_at: UnixMillis(0),
            turn_id: Some(t1.id),
        };
        let (a, b) = (image("a.png"), image("b.png"));
        t1.attachments = vec![a.clone(), b.clone()];
        let effects = open(&mut screen, page(vec![(t1, Vec::new())], None, 1));
        let asked: Vec<&Effect> = effects
            .iter()
            .filter(|e| matches!(e, Effect::LoadAttachment { .. }))
            .collect();
        assert_eq!(
            asked,
            [
                &Effect::LoadAttachment { id: a.id },
                &Effect::LoadAttachment { id: b.id }
            ]
        );
        let shown = |screen: &ConversationScreen| {
            view(screen).turns[0]
                .attachments
                .iter()
                .map(|t| (t.file_name.clone(), t.loaded, t.failed))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown(&screen),
            [
                ("a.png".to_owned(), false, false),
                ("b.png".to_owned(), false, false)
            ]
        );
        let again = screen.update(Event::AttachmentLoaded {
            id: a.id,
            loaded: true,
        });
        assert!(
            !again
                .iter()
                .any(|e| matches!(e, Effect::LoadAttachment { .. })),
            "asked once"
        );
        screen.update(Event::AttachmentLoaded {
            id: b.id,
            loaded: false,
        });
        assert_eq!(
            shown(&screen),
            [
                ("a.png".to_owned(), true, false),
                ("b.png".to_owned(), false, true)
            ]
        );
    }

    #[test]
    fn it_loads_the_newest_turns_then_follows_the_stream_from_the_last_event_id() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let opened = screen.update(Event::Opened);
        assert!(
            opened
                .iter()
                .any(|effect| matches!(effect, Effect::LoadChatChanges { .. })),
            "the changes are read with the thread"
        );
        assert_eq!(
            opened[..1],
            [Effect::LoadConversation {
                chat_id: chat.id,
                before: None,
                generation: 1
            }]
        );
        assert_eq!(view(&screen).phase, ChatPhase::Connecting);
        let t1 = turn(chat.id, 1, TurnStatus::Completed, "hello");
        let events = vec![text(5, &t1, "Hi **there**")];
        let effects = screen.update(Event::Loaded {
            generation: 1,
            before: None,
            chat: None,
            page: page(vec![(t1, events)], Some(1), 9),
        });
        assert_eq!(
            effects,
            [Effect::SubscribeChat {
                chat_id: chat.id,
                since: Some(9),
                generation: 1,
                delay: Duration::ZERO
            }]
        );
        started(&mut screen);
        let v = view(&screen);
        assert_eq!(v.phase, ChatPhase::Idle);
        assert!(v.can_load_earlier);
        assert_eq!(v.turns.len(), 1);
        assert!(matches!(
            &v.turns[0].items[0],
            TurnItemView::Text { doc } if !doc.is_empty()
        ));
        assert_eq!(v.turns[0].status_label, "Done");
        // A stale load is dropped.
        assert_eq!(
            screen.update(Event::Loaded {
                generation: 0,
                before: None,
                chat: None,
                page: page(vec![], None, 0)
            }),
            []
        );
    }

    #[test]
    fn a_turn_says_which_account_it_was_billed_to_and_nothing_when_unknown() {
        use crate::testing::account;
        use ot_client::domain::CredentialKind::{ApiKey, Subscription};

        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut billed = turn(chat.id, 1, TurnStatus::Completed, "one");
        billed.agent_account = Some(account(
            "claude",
            Subscription,
            Some("you@org.com"),
            Some("max"),
        ));
        let mut key = turn(chat.id, 2, TurnStatus::Completed, "two");
        key.agent_account = Some(account("codex", ApiKey, None, None));
        let unknown = turn(chat.id, 3, TurnStatus::Completed, "three");
        open(
            &mut screen,
            page(
                vec![(billed, vec![]), (key, vec![]), (unknown, vec![])],
                None,
                1,
            ),
        );
        let labels: Vec<_> = view(&screen)
            .turns
            .into_iter()
            .map(|t| t.billed_account)
            .collect();
        assert_eq!(
            labels,
            [
                Some("Claude Max: you@org.com".to_owned()),
                Some("API key".to_owned()),
                None
            ]
        );
    }

    #[test]
    fn events_merge_by_id_without_repeats_and_deltas_are_superseded_by_the_stored_text() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let running = turn(chat.id, 1, TurnStatus::Running, "go");
        let overlap = text(7, &running, "Part one.");
        open(
            &mut screen,
            page(vec![(running.clone(), vec![overlap.clone()])], None, 6),
        );
        started(&mut screen);

        // The replay repeats event 7: nothing doubles.
        stream(&mut screen, ChatStreamEvent::Event { event: overlap });
        assert_eq!(view(&screen).turns[0].items.len(), 1);

        // Live text: a snapshot replaces, deltas append, the stored text supersedes both.
        stream(
            &mut screen,
            ChatStreamEvent::Snapshot {
                chat_id: chat.id,
                turn_id: running.id,
                text: "Par".to_owned(),
            },
        );
        for piece in ["t t", "wo"] {
            stream(
                &mut screen,
                ChatStreamEvent::Delta {
                    chat_id: chat.id,
                    turn_id: running.id,
                    text: piece.to_owned(),
                },
            );
        }
        let v = view(&screen);
        assert_eq!(v.phase, ChatPhase::Writing);
        assert_eq!(
            v.turns[0]
                .streaming
                .as_ref()
                .map(ot_markdown::to_plain_text)
                .as_deref(),
            Some("Part two")
        );
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: text(8, &running, "Part two."),
            },
        );
        let v = view(&screen);
        assert!(v.turns[0].streaming.is_none());
        assert_eq!(v.turns[0].items.len(), 2);
        assert_eq!(v.phase, ChatPhase::Thinking);
        assert_eq!(screen.cursor, 8);
    }

    #[test]
    fn a_running_call_shows_its_latest_output_until_its_result() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "test it");
        let call = tool_call(1, &t, "c1", "Bash", json!({"command": "cargo test"}));
        open(&mut screen, page(vec![(t.clone(), vec![call])], None, 1));
        started(&mut screen);
        let output = |screen: &ConversationScreen| {
            view(screen).turns[0]
                .items
                .iter()
                .find_map(|item| match item {
                    TurnItemView::Activity { group } => group.steps.first(),
                    _ => None,
                })
                .map(|step| match &step.detail {
                    ActivityDetailView::Tool { call } => {
                        (call.output.clone(), call.pending, step.output_note.clone())
                    }
                    ActivityDetailView::Thought { .. } => (None, false, None),
                })
                .expect("the step")
        };
        opened_view(&mut screen);
        assert_eq!(output(&screen), (None, true, None));

        for text in ["tick 1", "tick 1\ntick 2"] {
            stream(
                &mut screen,
                ChatStreamEvent::ToolOutput {
                    chat_id: chat.id,
                    turn_id: t.id,
                    call_id: "c1".to_owned(),
                    output: text.to_owned(),
                },
            );
        }
        // Each replaces the one before, and none is kept for offline.
        assert_eq!(
            output(&screen),
            (Some("tick 1\ntick 2".to_owned()), true, None)
        );
        // The offline cache keeps a turn's stored events only.
        let cached = serde_json::to_string(&screen.turns[0].events).expect("json");
        assert!(!cached.contains("tick 1"), "{cached}");

        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: tool_result(2, &t, "c1", "all passed"),
            },
        );
        let (shown, pending, _) = output(&screen);
        assert_eq!((shown.as_deref(), pending), (Some("all passed"), false));
    }

    #[test]
    fn a_visual_shows_in_place_of_its_tool_call_above_the_reply() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "chart it");
        let tool = "mcp__openthrottle-apex__show_visual";
        let events = vec![
            tool_call(1, &t, "a", "Read", json!({"file_path": "times.csv"})),
            tool_result(2, &t, "a", "1,2,3"),
            tool_call(
                3,
                &t,
                "v",
                tool,
                json!({"html": "<svg id='chart'></svg>", "title": "Build times"}),
            ),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 3));
        started(&mut screen);
        let v = opened_view(&mut screen);
        // It shows as soon as the call is made, while the tool runs.
        assert_eq!(v.phase_label, "Drawing a visual…");
        let items = &v.turns[0].items;
        assert!(matches!(&items[0], TurnItemView::Activity { group } if group.steps.len() == 1));
        assert_eq!(
            items[1],
            TurnItemView::Visual {
                id: "v".to_owned(),
                title: Some("Build times".to_owned()),
                label: "Visual: Build times".to_owned(),
                html: "<svg id='chart'></svg>".to_owned(),
                fullscreen: false,
            }
        );
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: tool_result(4, &t, "v", "Shown above your reply."),
            },
        );
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: text(5, &t, "Builds got faster."),
            },
        );
        let items = view(&screen).turns[0].items.clone();
        assert_eq!(items.len(), 3, "{items:?}");
        assert!(
            matches!(&items[1], TurnItemView::Visual { label, .. } if label == "Visual: Build times")
        );
        assert!(matches!(&items[2], TurnItemView::Text { .. }));
    }

    /// The `html` of the turn's first visual.
    fn visual_html(screen: &ConversationScreen) -> String {
        view(screen).turns[0]
            .items
            .iter()
            .find_map(|item| match item {
                TurnItemView::Visual { html, .. } => Some(html.clone()),
                _ => None,
            })
            .expect("a visual")
    }

    #[test]
    fn a_visual_with_inlined_images_draws_the_kept_html() {
        let chat = chat("c", 1, false);
        let id = "c0".repeat(32);
        let input = "<img src=\"shot.png\">";
        let inlined = "<img src=\"data:image/png;base64,iVBORw0KGgo=\">";
        let t = turn(chat.id, 1, TurnStatus::Completed, "show me");
        let events = vec![
            tool_call(1, &t, "v", "show_visual", json!({"html": input})),
            tool_result(
                2,
                &t,
                "v",
                &format!(r#"{{"shown":true,"images":1,"visual":"ot-visual:{id}"}}"#),
            ),
            // A visual shown before ot-mcp kept inlined HTML: its result names none.
            tool_call(3, &t, "old", "show_visual", json!({"html": "<p>old</p>"})),
            tool_result(4, &t, "old", "Shown above your reply."),
        ];
        let history = page(vec![(t, events)], None, 4);

        let mut screen = online(&chat);
        let effects = open(&mut screen, history.clone());
        let asked: Vec<&Effect> = effects
            .iter()
            .filter(|e| matches!(e, Effect::LoadVisual { .. }))
            .collect();
        assert_eq!(asked, [&Effect::LoadVisual { id: id.clone() }]);
        // The input until the kept HTML arrives.
        assert_eq!(visual_html(&screen), input);
        let again = screen.update(Event::VisualLoaded {
            id: id.clone(),
            html: Some(inlined.to_owned()),
        });
        assert!(!again.iter().any(|e| matches!(e, Effect::LoadVisual { .. })));
        assert_eq!(visual_html(&screen), inlined);
        let olds: Vec<String> = view(&screen).turns[0]
            .items
            .iter()
            .filter_map(|item| match item {
                TurnItemView::Visual { id, html, .. } if id == "old" => Some(html.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(olds, ["<p>old</p>"]);

        // Opened again from history (the image file long gone): the kept HTML, from otd.
        let mut reopened = online(&chat);
        let effects = open(&mut reopened, history);
        assert!(effects.contains(&Effect::LoadVisual { id: id.clone() }));
        reopened.update(Event::VisualLoaded {
            id,
            html: Some(inlined.to_owned()),
        });
        assert_eq!(visual_html(&reopened), inlined);
    }

    #[test]
    fn a_kept_visual_that_cannot_be_fetched_draws_its_input() {
        let chat = chat("c", 1, false);
        let id = "d1".repeat(32);
        let t = turn(chat.id, 1, TurnStatus::Completed, "show me");
        let events = vec![
            tool_call(
                1,
                &t,
                "v",
                "show_visual",
                json!({"html": "<img src=a.png>"}),
            ),
            tool_result(2, &t, "v", &format!("Shown (kept as ot-visual:{id}).")),
        ];
        let mut screen = online(&chat);
        open(&mut screen, page(vec![(t, events)], None, 2));
        let again = screen.update(Event::VisualLoaded { id, html: None });
        assert!(!again.iter().any(|e| matches!(e, Effect::LoadVisual { .. })));
        assert_eq!(visual_html(&screen), "<img src=a.png>");
    }

    #[test]
    fn a_visual_the_tool_refused_shows_as_a_tool_call() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "chart it");
        let events = vec![
            tool_call(1, &t, "v", "show_visual", json!({"html": "<p>x</p>"})),
            event(
                2,
                &t,
                "toolResult",
                json!({"kind": "toolResult", "id": "v", "output": "denied", "isError": true}),
            ),
            tool_call(3, &t, "w", "show_visual", json!({"html": " "})),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 3));
        let items = opened_view(&mut screen).turns[0].items.clone();
        let [TurnItemView::Activity { group }] = &items[..] else {
            panic!("expected one activity group, got {items:?}");
        };
        assert_eq!(group.steps.len(), 2);
        let ActivityDetailView::Tool { call } = &group.steps[0].detail else {
            panic!("expected a tool step");
        };
        assert!(call.is_error);
        // No title: the label still names it.
        let mut screen = online(&chat);
        let events = vec![tool_call(
            1,
            &t,
            "v",
            "show_visual",
            json!({"html": "<p>x</p>"}),
        )];
        open(&mut screen, page(vec![(t.clone(), events)], None, 1));
        assert!(matches!(
            &view(&screen).turns[0].items[..],
            [TurnItemView::Visual { label, title: None, .. }] if label == "Visual"
        ));
    }

    fn demo_app() -> ot_client::ChatAppResource {
        ot_client::ChatAppResource {
            server: "demo".to_owned(),
            tool: "show_forecast".to_owned(),
            uri: "ui://demo/forecast".to_owned(),
            html: "<p>app</p>".to_owned(),
            meta: json!({"prefersBorder": true}),
            read_only_tools: vec!["get_forecast".to_owned()],
        }
    }

    /// A conversation with one finished `mcp__demo__show_forecast` call (`app`), its app resolved.
    fn with_app() -> (Chat, ConversationScreen) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "forecast");
        let events = vec![
            tool_call(
                1,
                &t,
                "app",
                "mcp__demo__show_forecast",
                json!({"city": "Oslo"}),
            ),
            tool_result(2, &t, "app", "Sunny in Oslo"),
        ];
        let effects = open(&mut screen, page(vec![(t, events)], None, 2));
        let generation = screen.generation;
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::ResolveApps { calls, .. } if calls[0].1 == "app")),
            "{effects:?}"
        );
        screen.update(Event::AppsResolved {
            generation,
            answers: vec![ChatAppResolution {
                call_id: "app".to_owned(),
                app: Some(demo_app()),
                error: None,
            }],
        });
        (chat, screen)
    }

    fn app_outbox(screen: &ConversationScreen) -> Vec<Value> {
        view(screen).turns[0]
            .items
            .iter()
            .find_map(|item| match item {
                TurnItemView::App { outbox, .. } => Some(
                    outbox
                        .iter()
                        .filter_map(|json| serde_json::from_str(json).ok())
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn surface(screen: &mut ConversationScreen, call_id: &str, message: Value) -> Vec<Effect> {
        screen.update(Event::SurfaceMessage {
            call_id: call_id.to_owned(),
            json: message.to_string(),
            dark: true,
        })
    }

    #[test]
    fn an_mcp_tool_calls_app_resolves_once_and_shows_below_the_call() {
        let (_chat, mut screen) = with_app();
        let items = opened_view(&mut screen).turns[0].items.clone();
        assert!(
            matches!(&items[0], TurnItemView::Activity { group } if group.steps[0].id == "app")
        );
        assert_eq!(
            items[1],
            TurnItemView::App {
                id: "app".to_owned(),
                label: "App: show_forecast (demo)".to_owned(),
                state: AppSurfaceView::Ready {
                    html: "<p>app</p>".to_owned(),
                    border: true
                },
                outbox: Vec::new(),
                fullscreen: false,
            }
        );
        // Asked once: later updates do not ask again.
        assert!(screen.update(Event::Ticked { generation: 0 }).is_empty());
    }

    #[test]
    fn the_bridge_initializes_then_sends_the_calls_input_and_result() {
        let (_chat, mut screen) = with_app();
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 1, "method": "ui/initialize", "params": {}}),
        );
        let outbox = app_outbox(&screen);
        assert_eq!(outbox[0]["id"], 1);
        assert_eq!(outbox[0]["result"]["hostContext"]["theme"], "dark");
        assert_eq!(outbox[0]["result"]["hostInfo"]["name"], "OpenThrottle");
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "method": "ui/notifications/initialized"}),
        );
        let outbox = app_outbox(&screen);
        assert_eq!(outbox[1]["method"], "ui/notifications/tool-input");
        assert_eq!(outbox[1]["params"]["arguments"], json!({"city": "Oslo"}));
        assert_eq!(outbox[2]["method"], "ui/notifications/tool-result");
        assert_eq!(outbox[2]["params"]["content"][0]["text"], "Sunny in Oslo");
        // Something the host does not do is refused, not ignored.
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 9, "method": "ui/request-teleport", "params": {}}),
        );
        assert_eq!(app_outbox(&screen)[3]["error"]["code"], -32601);
    }

    fn app_fullscreen(screen: &ConversationScreen) -> bool {
        view(screen).turns[0].items.iter().any(|item| {
            matches!(
                item,
                TurnItemView::App {
                    fullscreen: true,
                    ..
                }
            )
        })
    }

    fn request_mode(screen: &mut ConversationScreen, id: u64, mode: &str) {
        surface(
            screen,
            "app",
            json!({"jsonrpc": "2.0", "id": id, "method": "ui/request-display-mode",
                "params": {"mode": mode}}),
        );
    }

    fn mode_changed(mode: &str) -> Value {
        json!({"jsonrpc": "2.0", "method": "ui/notifications/host-context-changed",
            "params": {"displayMode": mode}})
    }

    #[test]
    fn an_app_goes_full_screen_and_back_inline_when_it_asks() {
        let (_chat, mut screen) = with_app();
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 1, "method": "ui/initialize", "params": {}}),
        );
        let host = &app_outbox(&screen)[0]["result"]["hostContext"];
        assert_eq!(host["displayMode"], "inline");
        assert_eq!(
            host["availableDisplayModes"],
            json!(["inline", "fullscreen"])
        );

        request_mode(&mut screen, 2, "fullscreen");
        assert!(app_fullscreen(&screen));
        let outbox = app_outbox(&screen);
        assert_eq!(outbox[1]["id"], 2);
        assert_eq!(outbox[1]["result"], json!({"mode": "fullscreen"}));
        assert_eq!(outbox[2], mode_changed("fullscreen"));

        // Asking for the mode it is in answers, and tells nothing new.
        request_mode(&mut screen, 3, "fullscreen");
        let outbox = app_outbox(&screen);
        assert_eq!(outbox.len(), 4);
        assert_eq!(outbox[3]["result"], json!({"mode": "fullscreen"}));

        request_mode(&mut screen, 4, "inline");
        assert!(!app_fullscreen(&screen));
        let outbox = app_outbox(&screen);
        assert_eq!(outbox[4]["result"], json!({"mode": "inline"}));
        assert_eq!(outbox[5], mode_changed("inline"));
    }

    #[test]
    fn an_unknown_display_mode_is_refused() {
        let (_chat, mut screen) = with_app();
        request_mode(&mut screen, 1, "pip");
        assert!(!app_fullscreen(&screen));
        let outbox = app_outbox(&screen);
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0]["id"], 1);
        assert_eq!(outbox[0]["error"]["code"], -32602);
    }

    #[test]
    fn closing_full_screen_from_the_host_tells_the_app() {
        let (_chat, mut screen) = with_app();
        request_mode(&mut screen, 1, "fullscreen");
        assert!(app_fullscreen(&screen));
        assert!(screen.update(Event::LeaveAppFullscreen).is_empty());
        assert!(!app_fullscreen(&screen));
        let outbox = app_outbox(&screen);
        assert_eq!(outbox.len(), 3);
        assert_eq!(outbox[2], mode_changed("inline"));
        // Nothing is full screen any more: closing again tells nobody.
        screen.update(Event::LeaveAppFullscreen);
        assert_eq!(app_outbox(&screen).len(), 3);
    }

    #[test]
    fn the_user_expands_an_app_and_it_is_told() {
        let (_chat, mut screen) = with_app();
        let expand = || Event::EnterAppFullscreen {
            call_id: "app".to_owned(),
        };
        assert!(screen.update(expand()).is_empty());
        assert!(app_fullscreen(&screen));
        assert_eq!(app_outbox(&screen), vec![mode_changed("fullscreen")]);
        // Expanding it again changes nothing.
        screen.update(expand());
        assert_eq!(app_outbox(&screen).len(), 1);
        // The app asking to be inline again is granted.
        request_mode(&mut screen, 1, "inline");
        assert!(!app_fullscreen(&screen));
        assert_eq!(app_outbox(&screen)[2], mode_changed("inline"));
    }

    #[test]
    fn the_user_expands_a_visual_and_closes_it() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "chart it");
        let events = vec![tool_call(
            1,
            &t,
            "v",
            "mcp__openthrottle-apex__show_visual",
            json!({"html": "<svg></svg>"}),
        )];
        open(&mut screen, page(vec![(t, events)], None, 1));
        started(&mut screen);
        let visual_fullscreen = |screen: &ConversationScreen| {
            view(screen).turns[0].items.iter().any(|item| {
                matches!(
                    item,
                    TurnItemView::Visual {
                        fullscreen: true,
                        ..
                    }
                )
            })
        };
        assert!(!visual_fullscreen(&screen));
        screen.update(Event::EnterAppFullscreen {
            call_id: "v".to_owned(),
        });
        assert!(visual_fullscreen(&screen));
        screen.update(Event::LeaveAppFullscreen);
        assert!(!visual_fullscreen(&screen));
    }

    #[test]
    fn an_apps_tool_call_goes_to_its_server_and_the_answer_back_to_it() {
        let (chat, mut screen) = with_app();
        let effects = surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": "r1", "method": "tools/call",
                "params": {"name": "get_forecast", "arguments": {"city": "Bergen"}}}),
        );
        let [
            Effect::CallAppTool {
                chat_id,
                call_id,
                request_id,
                tool,
                arguments,
                ..
            },
        ] = &effects[..]
        else {
            panic!("expected one tool call, got {effects:?}");
        };
        assert_eq!(
            (*chat_id, call_id.as_str(), request_id, tool.as_str()),
            (chat.id, "app", &json!("r1"), "get_forecast")
        );
        assert_eq!(arguments.get("city"), Some(&json!("Bergen")));
        screen.update(Event::AppToolAnswered {
            call_id: "app".to_owned(),
            request_id: json!("r1"),
            result: Ok(json!({"content": [{"type": "text", "text": "Rain"}]})),
        });
        screen.update(Event::AppToolAnswered {
            call_id: "app".to_owned(),
            request_id: json!("r2"),
            result: Err("the server is gone".to_owned()),
        });
        let outbox = app_outbox(&screen);
        assert_eq!(outbox[0]["result"]["content"][0]["text"], "Rain");
        assert_eq!(outbox[1]["error"]["message"], "the server is gone");
    }

    /// The surface `call_id`'s pending asks.
    fn asks(screen: &ConversationScreen) -> Vec<(String, AppAskView)> {
        view(screen).turns[0]
            .items
            .iter()
            .filter_map(|item| match item {
                TurnItemView::AppAsk { call_id, ask, .. } => Some((call_id.clone(), ask.clone())),
                _ => None,
            })
            .collect()
    }

    fn answer(
        screen: &mut ConversationScreen,
        call_id: &str,
        ask_id: u64,
        allow: bool,
    ) -> Vec<Effect> {
        screen.update(Event::AppAskAnswered {
            call_id: call_id.to_owned(),
            ask_id,
            choice: if allow {
                PermissionChoice::Allow
            } else {
                PermissionChoice::Deny
            },
        })
    }

    #[test]
    fn an_apps_write_tool_waits_for_the_user_and_a_deny_refuses_it() {
        let (chat, mut screen) = with_app();
        // set_alarm is not read-only: nothing is called yet.
        let effects = surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": "w1", "method": "tools/call",
                "params": {"name": "set_alarm", "arguments": {"at": "07:00"}}}),
        );
        // Nothing but the wait to announce the ask.
        assert!(
            matches!(effects.as_slice(), [Effect::AnnounceChat { .. }]),
            "{effects:?}"
        );
        let generation = screen.stream_generation;
        screen.update(Event::AnnouncementDue { generation });
        assert_eq!(
            view(&screen).status_strip.announcement,
            r#"Permission needed. Allow set_alarm? {"at":"07:00"}."#
        );
        let pending = asks(&screen);
        let [(call_id, ask)] = &pending[..] else {
            panic!("expected one ask, got {pending:?}");
        };
        assert_eq!(call_id, "app");
        assert_eq!(ask.action, "set_alarm");
        assert_eq!(ask.summary, r#"{"at":"07:00"}"#);
        assert_eq!(ask.asker, "The show_forecast app (demo) asks");
        assert!(ask.input.contains("\"tool\": \"set_alarm\""));
        // The card sits right below the app.
        let items = view(&screen).turns[0].items.clone();
        assert!(matches!(&items[1], TurnItemView::App { .. }));
        assert!(matches!(
            &items[2],
            TurnItemView::AppAsk {
                can_respond: true,
                ..
            }
        ));

        let effects = answer(&mut screen, "app", ask.ask_id, true);
        assert!(matches!(
            &effects[..],
            [Effect::CallAppTool { chat_id, tool, request_id, .. }]
                if *chat_id == chat.id && tool == "set_alarm" && *request_id == json!("w1")
        ));
        // Answered once: a second answer does nothing.
        assert!(answer(&mut screen, "app", ask.ask_id, true).is_empty());
        assert!(asks(&screen).is_empty());

        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": "w2", "method": "tools/call",
                "params": {"name": "set_alarm", "arguments": {"at": "08:00"}}}),
        );
        let ask = asks(&screen)[0].1.clone();
        assert!(answer(&mut screen, "app", ask.ask_id, false).is_empty());
        let outbox = app_outbox(&screen);
        assert_eq!(outbox.last().map(|m| m["id"].clone()), Some(json!("w2")));
        assert_eq!(
            outbox.last().map(|m| m["error"]["code"].clone()),
            Some(json!(-32000))
        );
        // What was decided stays, in its place.
        let decided: Vec<_> = view(&screen).turns[0]
            .items
            .iter()
            .filter_map(|item| match item {
                TurnItemView::AppAskDecided { decided } => Some(decided.outcome),
                _ => None,
            })
            .collect();
        assert_eq!(
            decided,
            [PermissionOutcome::Allowed, PermissionOutcome::Denied]
        );
    }

    #[test]
    fn links_messages_and_file_saves_ask_first() {
        let (chat, mut screen) = with_app();
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 1, "method": "ui/open-link",
                "params": {"url": "https://example.com/a"}}),
        );
        // An unsafe link is refused without asking.
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 2, "method": "ui/open-link",
                "params": {"url": "javascript:alert(1)"}}),
        );
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 3, "method": "ui/message",
                "params": {"role": "user", "content": [{"type": "text", "text": "What to wear?"}]}}),
        );
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 4, "method": "ui/download-file",
                "params": {"filename": "forecast.csv", "text": "day,temp"}}),
        );
        assert_eq!(view(&screen).open_link, None);
        let pending = asks(&screen);
        let actions: Vec<&str> = pending.iter().map(|(_, a)| a.action.as_str()).collect();
        assert_eq!(
            actions,
            [
                "opening a link",
                "sending a message as you",
                "saving a file"
            ]
        );
        assert_eq!(pending[2].1.summary, "forecast.csv (8 bytes) to Downloads");
        assert_eq!(app_outbox(&screen)[0]["error"]["code"], -32000);

        assert!(answer(&mut screen, "app", pending[0].1.ask_id, true).is_empty());
        assert_eq!(
            view(&screen).open_link,
            Some(OpenLinkView {
                token: 1,
                url: "https://example.com/a".to_owned()
            })
        );
        let effects = answer(&mut screen, "app", pending[1].1.ask_id, true);
        assert!(matches!(
            &effects[..],
            [Effect::SendChat { token: APP_MESSAGE_TOKEN, chat_id: Some(id), prompt, .. }]
                if *id == chat.id && prompt == "What to wear?"
        ));
        let effects = answer(&mut screen, "app", pending[2].1.ask_id, true);
        let [
            Effect::SaveAppFile {
                name,
                bytes,
                request_id,
                ..
            },
        ] = &effects[..]
        else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!(
            (name.as_str(), &bytes[..], request_id),
            ("forecast.csv", &b"day,temp"[..], &Some(json!(4)))
        );
        screen.update(Event::AppFileSaved {
            call_id: "app".to_owned(),
            request_id: Some(json!(4)),
            result: Ok("forecast (2).csv".to_owned()),
        });
        let outbox = app_outbox(&screen);
        assert_eq!(
            outbox.last().map(|m| m["result"]["savedAs"].clone()),
            Some(json!("forecast (2).csv"))
        );
    }

    #[test]
    fn asks_wait_while_offline() {
        let (_chat, mut screen) = with_app();
        surface(
            &mut screen,
            "app",
            json!({"jsonrpc": "2.0", "id": 1, "method": "ui/open-link",
                "params": {"url": "https://example.com"}}),
        );
        let ask = asks(&screen)[0].1.clone();
        screen.set_online(false);
        assert!(matches!(
            view(&screen).turns[0].items.last(),
            Some(TurnItemView::AppAsk {
                can_respond: false,
                ..
            })
        ));
        answer(&mut screen, "app", ask.ask_id, true);
        assert_eq!(view(&screen).open_link, None);
        assert_eq!(asks(&screen).len(), 1);
    }

    #[test]
    fn a_link_in_a_visual_asks_then_opens_and_nothing_else_it_sends_does_anything() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "chart");
        let events = vec![tool_call(
            1,
            &t,
            "v",
            "show_visual",
            json!({"html": "<a href=x>x</a>"}),
        )];
        open(&mut screen, page(vec![(t, events)], None, 1));
        let effects = surface(
            &mut screen,
            "v",
            json!({"jsonrpc": "2.0", "id": "l", "method": "tools/call", "params": {"name": "x"}}),
        );
        assert!(effects.is_empty());
        assert!(asks(&screen).is_empty());
        surface(
            &mut screen,
            "v",
            json!({"jsonrpc": "2.0", "id": "ot-link-1", "method": "ui/open-link",
                "params": {"url": "https://example.com/docs"}}),
        );
        let pending = asks(&screen);
        assert_eq!(pending[0].1.asker, "The visual asks");
        assert!(matches!(
            &view(&screen).turns[0].items[..],
            [TurnItemView::Visual { .. }, TurnItemView::AppAsk { .. }]
        ));
        answer(&mut screen, "v", pending[0].1.ask_id, true);
        assert_eq!(
            view(&screen).open_link.map(|l| l.url),
            Some("https://example.com/docs".to_owned())
        );
    }

    #[test]
    fn a_thread_with_many_mcp_calls_asks_about_their_apps_once() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "look");
        let mut events = Vec::new();
        for n in 0..60 {
            let id = format!("call-{n}");
            events.push(tool_call(
                2 * n + 1,
                &t,
                &id,
                "mcp__demo__show_forecast",
                json!({"n": n}),
            ));
            events.push(tool_result(2 * n + 2, &t, &id, "done"));
        }
        let effects = open(&mut screen, page(vec![(t, events)], None, 120));
        let asks: Vec<usize> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::ResolveApps { calls, .. } => Some(calls.len()),
                _ => None,
            })
            .collect();
        assert_eq!(asks, [60], "one ask for every call");
    }

    #[test]
    fn a_tool_without_an_app_shows_nothing_and_an_unavailable_one_is_retried() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let events = vec![
            tool_call(1, &t, "a", "mcp__demo__plain", json!({})),
            tool_result(2, &t, "a", "ok"),
            tool_call(3, &t, "b", "mcp__demo__other", json!({})),
            tool_result(4, &t, "b", "ok"),
            tool_call(5, &t, "c", "Bash", json!({"command": "ls"})),
            tool_result(6, &t, "c", "ok"),
            tool_call(
                7,
                &t,
                "v",
                "mcp__ot__show_visual",
                json!({"html": "<p>v</p>"}),
            ),
            tool_result(8, &t, "v", "Shown"),
        ];
        let effects = open(&mut screen, page(vec![(t, events)], None, 8));
        let asked: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::ResolveApps { calls, .. } => Some(calls),
                _ => None,
            })
            .flatten()
            .map(|(_, call_id)| call_id.as_str())
            .collect();
        // MCP calls only: not built-in tools, and not visuals.
        assert_eq!(asked, ["a", "b"]);
        let generation = screen.generation;
        screen.update(Event::AppsResolved {
            generation,
            answers: vec![
                ChatAppResolution {
                    call_id: "a".to_owned(),
                    app: None,
                    error: None,
                },
                ChatAppResolution {
                    call_id: "b".to_owned(),
                    app: None,
                    error: Some("the server did not start".to_owned()),
                },
            ],
        });
        let apps: Vec<_> = view(&screen).turns[0]
            .items
            .iter()
            .filter_map(|item| match item {
                TurnItemView::App { id, state, .. } => Some((id.clone(), state.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            apps,
            [(
                "b".to_owned(),
                AppSurfaceView::Unavailable {
                    message: "the server did not start".to_owned()
                }
            )]
        );
        // A refresh asks again about the one that failed, not the one without an app.
        let effects = screen.update(Event::Refresh);
        let asked: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::ResolveApps { calls, .. } => Some(calls),
                _ => None,
            })
            .flatten()
            .map(|(_, call_id)| call_id.as_str())
            .collect();
        assert_eq!(asked, ["b"]);
    }

    #[test]
    fn the_same_app_failure_shows_once_per_turn() {
        const DOWN: &str = "the server did not start";
        const SIGN_IN: &str = "sign in again";
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let first = turn(chat.id, 1, TurnStatus::Completed, "go");
        let second = turn(chat.id, 2, TurnStatus::Completed, "again");
        // Each call's id, server and failure; `None` is an app that resolved.
        let in_first = [
            ("a1", "demo", Some(DOWN)),
            ("a2", "demo", Some(DOWN)),
            ("ready1", "demo", None),
            ("a3", "demo", Some(DOWN)),
            ("a4", "demo", Some(SIGN_IN)),
            ("b1", "other", Some(DOWN)),
            ("b2", "other", Some(DOWN)),
            ("ready2", "demo", None),
        ];
        let in_second = [("c1", "demo", Some(DOWN)), ("c2", "demo", Some(DOWN))];
        let mut seq = 0;
        let mut events = |t: &ChatTurn, calls: &[(&str, &str, Option<&str>)]| {
            let mut events = Vec::new();
            for (n, (id, server, _)) in calls.iter().enumerate() {
                let tool = format!("mcp__{server}__tool_{n}");
                events.push(tool_call(seq + 1, t, id, &tool, json!({})));
                events.push(tool_result(seq + 2, t, id, "ok"));
                seq += 2;
            }
            events
        };
        let first_events = events(&first, &in_first);
        let second_events = events(&second, &in_second);
        open(
            &mut screen,
            page(
                vec![(first, first_events), (second, second_events)],
                None,
                20,
            ),
        );
        let generation = screen.generation;
        screen.update(Event::AppsResolved {
            generation,
            answers: in_first
                .iter()
                .chain(&in_second)
                .map(|(id, _, error)| ChatAppResolution {
                    call_id: (*id).to_owned(),
                    app: error.is_none().then(demo_app),
                    error: error.map(str::to_owned),
                })
                .collect(),
        });
        let drawn = |screen: &ConversationScreen, turn: usize| -> Vec<String> {
            view(screen).turns[turn]
                .items
                .iter()
                .filter_map(|item| match item {
                    TurnItemView::App { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(drawn(&screen, 0), ["a1", "ready1", "a4", "b1", "ready2"]);
        assert_eq!(drawn(&screen, 1), ["c1"]);

        // Zen counts each note once too.
        screen.set_visibility(ActivityVisibility::Zen);
        let hidden: Vec<Option<String>> = view(&screen)
            .turns
            .iter()
            .map(|t| t.hidden.as_ref().map(|h| h.label.clone()))
            .collect();
        assert_eq!(
            hidden,
            [
                Some("8 steps and 5 cards hidden".to_owned()),
                Some("2 steps and 1 card hidden".to_owned())
            ]
        );

        // A refresh asks again about every failed call, drawn or not.
        let effects = screen.update(Event::Refresh);
        let asked: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::ResolveApps { calls, .. } => Some(calls),
                _ => None,
            })
            .flatten()
            .map(|(_, call_id)| call_id.as_str())
            .collect();
        assert_eq!(asked, ["a1", "a2", "a3", "a4", "b1", "b2", "c1", "c2"]);
    }

    #[test]
    fn tool_calls_pair_with_results_and_group_by_category() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "fix it");
        let events = vec![
            event(
                1,
                &t,
                "thinking",
                json!({"kind": "thinking", "text": "hmm"}),
            ),
            tool_call(2, &t, "a", "Read", json!({"file_path": "src/lib.rs"})),
            tool_call(3, &t, "b", "Read", json!({"file_path": "src/app.rs"})),
            tool_result(4, &t, "a", "contents a"),
            event(
                5,
                &t,
                "permissionDenied",
                json!({"kind": "permissionDenied", "tool": "Bash", "message": "not allowed"}),
            ),
            tool_call(
                6,
                &t,
                "c",
                "Bash",
                json!({"command": "cargo test\nsecond line"}),
            ),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 6));
        started(&mut screen);
        let v = opened_view(&mut screen);
        let items = &v.turns[0].items;
        let TurnItemView::Activity { group } = &items[0] else {
            panic!("expected an activity group, got {:?}", items[0]);
        };
        // One line for the turn: the permission denial does not split it.
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(group.steps.len(), 4);
        assert_eq!(group.steps[0].kind, ActivityKind::Thought);
        assert_eq!(group.steps[0].target, "hmm");
        let ActivityDetailView::Tool { call } = &group.steps[1].detail else {
            panic!("expected a tool step");
        };
        assert_eq!(call.summary, "src/lib.rs");
        assert_eq!(call.output.as_deref(), Some("contents a"));
        let ActivityDetailView::Tool { call: second } = &group.steps[2].detail else {
            panic!("expected a tool step");
        };
        assert!(!call.pending && second.pending);
        assert!(matches!(&items[1], TurnItemView::PermissionDenied { tool, .. } if tool == "Bash"));
        assert_eq!(group.steps[3].kind, ActivityKind::Command);
        assert_eq!(group.steps[3].target, "cargo test");
        assert_eq!(v.phase, ChatPhase::RunningTool);
        assert_eq!(v.phase_label, "Running Bash…");

        // The result arrives live and the phase moves on.
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: tool_result(7, &t, "c", "ok"),
            },
        );
        assert_eq!(view(&screen).phase, ChatPhase::Thinking);
    }

    #[test]
    fn tool_categories_come_from_the_tool_name() {
        use ToolCategory::{Command, Edit, Other, Read, Search, Web};
        for (name, want) in [
            ("Bash", Command),
            ("Edit", Edit),
            ("Write", Edit),
            ("MultiEdit", Edit),
            ("Read", Read),
            ("Grep", Search),
            ("Glob", Search),
            ("WebFetch", Web),
            ("WebSearch", Web),
            ("mcp__thing__go", Other),
            ("Task", Other),
        ] {
            assert_eq!(ToolCategory::of_tool(name), want, "{name}");
        }
    }

    #[test]
    fn a_spawned_subagent_is_summed_up_by_its_name() {
        let input = json!({"fork_turns": "none", "task_name": "inner"});
        assert_eq!(tool_summary(ToolCategory::Other, &input), "inner");
    }

    #[test]
    fn a_finished_turn_shows_usage_and_a_failed_one_can_be_retried_with_its_settings() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let ok = turn(chat.id, 1, TurnStatus::Completed, "first");
        let mut failed = turn(chat.id, 2, TurnStatus::Failed, "second");
        failed.targets = vec![ot_client::domain::CheckoutId::new_v7()];
        let events_ok = vec![event(
            1,
            &ok,
            "finished",
            json!({"kind": "finished", "outcome": {"status": "success"}, "costUsd": 0.1234, "turns": 3}),
        )];
        let events_failed = vec![event(
            2,
            &failed,
            "finished",
            json!({"kind": "finished", "outcome": {"status": "error", "message": "boom"}}),
        )];
        open(
            &mut screen,
            page(
                vec![(ok, events_ok), (failed.clone(), events_failed)],
                None,
                2,
            ),
        );
        started(&mut screen);
        let v = view(&screen);
        assert_eq!(
            v.turns[0].usage.as_ref().map(|u| u.label.as_str()),
            Some("$0.12 · 3 steps")
        );
        assert!(!v.turns[0].can_retry, "only the newest turn");
        assert_eq!(v.turns[1].failure.as_deref(), Some("boom"));
        assert!(v.turns[1].can_retry);

        let effects = screen.update(Event::RetryTapped { turn_id: failed.id });
        assert_eq!(
            effects,
            [Effect::SendChat {
                token: RETRY_TOKEN,
                chat_id: Some(chat.id),
                prompt: "second".to_owned(),
                driver: None,
                settings: TurnSettings {
                    command_run_id: None,
                    subject: None,
                    model: Some("opus".to_owned()),
                    effort: Some("high".to_owned()),
                    access: Some(ChatAccess::Supervised),
                    targets: Some(failed.targets.clone()),
                    worktree: None,
                    plan_id: None,
                    browser: None,
                    browser_profile_id: None,
                    devices: None,
                    goal: None,
                },
                attachments: Vec::new(),
                environment: None,
                secrets: Vec::new(),
            }]
        );
        assert_eq!(
            screen.update(Event::RetryTapped { turn_id: failed.id }),
            [],
            "once"
        );

        // The retry is a new turn behind the failed one; the failed one is no longer the newest.
        let retry = turn(chat.id, 3, TurnStatus::Running, "second");
        screen.update(Event::Sent {
            sent: Box::new(ChatSent {
                chat: chat.clone(),
                turn: retry,
                queued: false,
            }),
        });
        let v = view(&screen);
        assert_eq!(v.turns.len(), 3);
        assert!(!v.turns[1].can_retry && v.turns[2].is_running);
    }

    #[test]
    fn queued_rows_offer_steer_on_the_oldest_and_name_the_keys() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        // As `chat.send` answered it: still `Queued`, with its job.
        let mut running = turn(chat.id, 1, TurnStatus::Queued, "long job");
        running.job_id = Some(ot_client::domain::JobId::new_v7());
        let first = turn(chat.id, 2, TurnStatus::Queued, "first");
        let second = turn(chat.id, 3, TurnStatus::Queued, "second");
        open(
            &mut screen,
            page(
                vec![(running, vec![]), (first, vec![]), (second, vec![])],
                None,
                3,
            ),
        );
        let v = view(&screen);
        assert!(screen.takes_follow_up());
        assert!(v.queued.iter().all(|row| row.can_steer));
        assert_eq!(v.queued[0].steer_hint, "Steer into this turn (⇧⌘S)");
        assert_eq!(v.queued[1].steer_hint, "Steer into this turn");
        assert_eq!(v.queued[0].edit_hint, "Edit this message");
        assert_eq!(v.queued[1].edit_hint, "Edit this message (⇧⌘E)");
    }

    #[test]
    fn queued_turns_form_a_strip_with_edit_remove_and_send_now() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let running = turn(chat.id, 1, TurnStatus::Running, "long job");
        let waiting = turn(chat.id, 2, TurnStatus::Queued, "then this");
        open(
            &mut screen,
            page(vec![(running, vec![]), (waiting.clone(), vec![])], None, 3),
        );
        started(&mut screen);
        let v = view(&screen);
        assert_eq!(v.turns.len(), 1, "the queued turn is not in the thread");
        assert_eq!(v.queued.len(), 1);
        assert_eq!(v.queued[0].prompt, "then this");
        assert!(v.queue_note.is_none());
        assert!(v.can_stop);

        assert_eq!(
            screen.update(Event::QueueEditTapped {
                turn_id: waiting.id,
                prompt: "  then that ".to_owned()
            }),
            [Effect::EditQueuedTurn {
                turn_id: waiting.id,
                prompt: "then that".to_owned()
            }]
        );
        assert_eq!(
            screen.update(Event::QueueSendNowTapped {
                turn_id: waiting.id
            }),
            [Effect::SendQueuedTurnNow {
                turn_id: waiting.id
            }]
        );
        assert_eq!(
            screen.update(Event::QueueRemoveTapped {
                turn_id: waiting.id
            }),
            [Effect::RemoveQueuedTurn {
                turn_id: waiting.id
            }]
        );
        let mut edited = waiting.clone();
        edited.prompt = "then that".to_owned();
        screen.update(Event::TurnChanged { turn: edited });
        assert_eq!(view(&screen).queued[0].prompt, "then that");
        screen.update(Event::QueueRemoved {
            turn_id: waiting.id,
        });
        assert!(view(&screen).queued.is_empty());

        // The running turn ends badly: queued follow-ups wait for the user.
        let chat_id = chat.id;
        let mut failed = turn(chat_id, 1, TurnStatus::Failed, "long job");
        failed.id = screen.turns[0].turn.id;
        let again = turn(chat_id, 2, TurnStatus::Queued, "left over");
        screen.update(Event::TurnChanged { turn: failed });
        screen.update(Event::TurnChanged { turn: again });
        let v = view(&screen);
        assert!(v.queue_note.is_some());
        assert!(!v.can_stop);
    }

    fn requested(id: i64, turn: &ChatTurn, request: &str, tool: &str, input: Value) -> ChatEvent {
        event(
            id,
            turn,
            "permissionRequested",
            json!({"kind": "permissionRequested", "requestId": request, "tool": tool, "input": input,
                   "description": "Runs a thing"}),
        )
    }

    fn resolved(id: i64, turn: &ChatTurn, request: &str, decision: Value, by: &str) -> ChatEvent {
        event(
            id,
            turn,
            "permissionResolved",
            json!({"kind": "permissionResolved", "requestId": request, "decision": decision, "by": by}),
        )
    }

    fn prompt_of(item: &TurnItemView) -> (&str, &str, bool, bool) {
        let TurnItemView::PermissionPrompt {
            request_id,
            summary,
            in_flight,
            can_respond,
            ..
        } = item
        else {
            panic!("expected a prompt, got {item:?}");
        };
        (request_id, summary, *in_flight, *can_respond)
    }

    #[test]
    fn a_requested_permission_is_a_pending_prompt_until_resolved() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            tool_call(1, &t, "a", "Bash", json!({"command": "ls -la"})),
            requested(2, &t, "r1", "Bash", json!({"command": "ls -la"})),
        ];
        // A reload of a running turn shows the pending prompt.
        open(&mut screen, page(vec![(t.clone(), events)], None, 2));
        started(&mut screen);
        let v = view(&screen);
        assert_eq!(
            prompt_of(&v.turns[0].items[1]),
            ("r1", "ls -la", false, true)
        );
        assert_eq!(v.phase_label, "Waiting for your answer…");
        let TurnItemView::PermissionPrompt { input, reason, .. } = &v.turns[0].items[1] else {
            panic!("prompt");
        };
        assert!(input.contains("\"command\": \"ls -la\""));
        assert_eq!(reason.as_deref(), Some("Runs a thing"));

        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: resolved(3, &t, "r1", json!({"behavior": "allow"}), "user"),
            },
        );
        let v = view(&screen);
        assert!(matches!(
            &v.turns[0].items[1],
            TurnItemView::PermissionResolved { tool, summary, outcome: PermissionOutcome::Allowed, message: None, .. }
                if tool == "Bash" && summary == "ls -la"
        ));
    }

    #[test]
    fn a_resolution_folded_before_its_request_still_settles_it() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            resolved(
                3,
                &t,
                "r1",
                json!({"behavior": "deny", "message": "no"}),
                "user",
            ),
            requested(2, &t, "r1", "Bash", json!({"command": "rm x"})),
        ];
        open(&mut screen, page(vec![(t, events)], None, 3));
        assert!(matches!(
            &view(&screen).turns[0].items[0],
            TurnItemView::PermissionResolved { outcome: PermissionOutcome::Denied, message: Some(m), .. } if m == "no"
        ));
    }

    #[test]
    fn resolutions_by_cancel_or_interrupt_and_a_settled_turn_clear_the_prompt() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            requested(1, &t, "r1", "Bash", json!({"command": "a"})),
            resolved(2, &t, "r1", json!({"behavior": "deny"}), "cancel"),
            requested(3, &t, "r2", "Bash", json!({"command": "b"})),
            resolved(4, &t, "r2", json!({"behavior": "deny"}), "interrupted"),
            requested(5, &t, "r3", "Bash", json!({"command": "c"})),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 5));
        let items = view(&screen).turns.remove(0).items;
        assert!(matches!(
            &items[0],
            TurnItemView::PermissionResolved {
                outcome: PermissionOutcome::Cancelled,
                ..
            }
        ));
        assert!(matches!(
            &items[1],
            TurnItemView::PermissionResolved {
                outcome: PermissionOutcome::Interrupted,
                ..
            }
        ));
        assert_eq!(prompt_of(&items[2]).0, "r3");

        // The turn ends with r3 unanswered: no prompt is left to answer.
        for (status, want) in [
            (TurnStatus::Cancelled, PermissionOutcome::Cancelled),
            (TurnStatus::Interrupted, PermissionOutcome::Interrupted),
            (TurnStatus::Failed, PermissionOutcome::Interrupted),
        ] {
            let mut ended = t.clone();
            ended.status = status;
            screen.update(Event::TurnChanged { turn: ended });
            let items = view(&screen).turns.remove(0).items;
            assert!(
                matches!(&items[2], TurnItemView::PermissionResolved { outcome, .. } if *outcome == want),
                "{status:?}: {:?}",
                items[2]
            );
        }
    }

    #[test]
    fn a_request_nobody_answered_says_so() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let refused = json!({"behavior": "deny", "message": "for the agent"});
        let events = vec![
            requested(1, &t, "r1", "Bash", json!({"command": "git fetch"})),
            resolved(2, &t, "r1", refused, "unanswered"),
            asked(3, &t, "q1"),
            answered(4, &t, "q1", Value::Null, "unanswered"),
        ];
        open(&mut screen, page(vec![(t, events)], None, 4));
        let items = view(&screen).turns.remove(0).items;
        assert!(matches!(
            &items[0],
            TurnItemView::PermissionResolved { outcome: PermissionOutcome::Unanswered, line, message: None, .. }
                if line == "Refused, nobody answered: git fetch"
        ));
        assert!(matches!(
            &items[1],
            TurnItemView::QuestionResolved { outcome: QuestionOutcome::Unanswered, line, .. }
                if *line == format!("{COLOR} (Nobody answered)")
        ));
    }

    #[test]
    fn answering_a_prompt_asks_the_daemon_once() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![requested(1, &t, "r1", "Bash", json!({"command": "ls"}))];
        open(&mut screen, page(vec![(t.clone(), events)], None, 1));
        let answer = |message: Option<&str>, choice| Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice,
            message: message.map(str::to_owned),
            scope: None,
        };
        // An unknown request is ignored.
        assert_eq!(
            screen.update(Event::PermissionAnswerTapped {
                turn_id: t.id,
                request_id: "nope".to_owned(),
                choice: PermissionChoice::Allow,
                message: None,
                scope: None,
            }),
            []
        );
        assert_eq!(
            screen.update(answer(Some("  not now  "), PermissionChoice::Deny)),
            [Effect::RespondPermission {
                chat_id: chat.id,
                turn_id: t.id,
                request_id: "r1".to_owned(),
                choice: PermissionChoice::Deny,
                message: Some("not now".to_owned()),
                rule: None,
            }]
        );
        let v = view(&screen);
        assert_eq!(prompt_of(&v.turns[0].items[0]), ("r1", "ls", true, false));
        // A second answer while one is on its way is refused.
        assert_eq!(screen.update(answer(None, PermissionChoice::Allow)), []);

        // A conflict frees the prompt, shows the reason and reads the thread again.
        let effects = screen.update(Event::PermissionAnswerFailed {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            message: Some("That permission request was already answered.".to_owned()),
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadConversation { .. }, Effect::Toast(_)]
        ));
        assert_eq!(
            effects[1],
            Effect::Toast(Toast::error(
                "Could not send your answer",
                "That permission request was already answered."
            ))
        );
        let v = view(&screen);
        assert_eq!(prompt_of(&v.turns[0].items[0]), ("r1", "ls", false, true));
        assert_eq!(v.banner, None);

        // A blank message and an allow carry no message.
        let blank = screen.update(answer(Some("  "), PermissionChoice::Deny));
        assert!(matches!(
            blank.as_slice(),
            [Effect::RespondPermission { message: None, .. }]
        ));
        // Once resolved, answering again is refused.
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: resolved(2, &t, "r1", json!({"behavior": "deny"}), "user"),
            },
        );
        assert_eq!(screen.update(answer(None, PermissionChoice::Allow)), []);
    }

    #[test]
    fn only_a_running_turn_online_can_be_answered() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut t = turn(chat.id, 1, TurnStatus::Queued, "go");
        t.job_id = Some(ot_client::domain::JobId::new_v7());
        let events = vec![requested(1, &t, "r1", "Bash", json!({"command": "ls"}))];
        open(&mut screen, page(vec![(t.clone(), events)], None, 1));
        let tap = Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::Allow,
            message: Some("ignored".to_owned()),
            scope: None,
        };
        // About to run, not running.
        assert!(!prompt_of(&view(&screen).turns[0].items[0]).3);
        assert_eq!(screen.update(tap.clone()), []);
        t.status = TurnStatus::Running;
        screen.update(Event::TurnChanged { turn: t });
        assert!(prompt_of(&view(&screen).turns[0].items[0]).3);
        // An allow never carries a message.
        assert!(matches!(
            screen.update(tap.clone()).as_slice(),
            [Effect::RespondPermission { message: None, .. }]
        ));
        screen.update(Event::PermissionAnswerFailed {
            turn_id: chat_turn_id(&screen),
            request_id: "r1".to_owned(),
            message: None,
        });
        screen.set_online(false);
        assert_eq!(screen.update(tap), []);
        assert!(!prompt_of(&view(&screen).turns[0].items[0]).3);
    }

    fn chat_turn_id(screen: &ConversationScreen) -> ChatTurnId {
        screen.turns[0].turn.id
    }

    const COLOR: &str = "Which color?";

    fn asked(id: i64, turn: &ChatTurn, request: &str) -> ChatEvent {
        event(
            id,
            turn,
            "questionAsked",
            json!({"kind": "questionAsked", "requestId": request, "questions": [{
                "question": COLOR, "header": "Color", "multiSelect": false,
                "options": [{"label": "red"}, {"label": "blue", "description": "Calm"}],
            }]}),
        )
    }

    fn answered(id: i64, turn: &ChatTurn, request: &str, answers: Value, by: &str) -> ChatEvent {
        event(
            id,
            turn,
            "questionAnswered",
            json!({"kind": "questionAnswered", "requestId": request, "answers": answers, "by": by}),
        )
    }

    fn colors(answer: &str) -> QuestionAnswers {
        QuestionAnswers::from([(COLOR.to_owned(), answer.to_owned())])
    }

    #[test]
    fn an_asked_question_is_a_card_until_answered() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(
            &mut screen,
            page(vec![(t.clone(), vec![asked(1, &t, "q1")])], None, 1),
        );
        started(&mut screen);
        let v = view(&screen);
        let TurnItemView::QuestionPrompt {
            request_id,
            questions,
            in_flight: false,
            can_respond: true,
            ..
        } = &v.turns[0].items[0]
        else {
            panic!("expected a question card, got {:?}", v.turns[0].items[0]);
        };
        assert_eq!(request_id, "q1");
        assert_eq!(questions[0].question, COLOR);
        assert_eq!(questions[0].header.as_deref(), Some("Color"));
        assert_eq!(questions[0].options[1].description.as_deref(), Some("Calm"));
        assert_eq!(v.phase_label, "Waiting for your answer…");

        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: answered(2, &t, "q1", json!({COLOR: "blue"}), "user"),
            },
        );
        assert_eq!(
            view(&screen).turns[0].items[0],
            TurnItemView::QuestionResolved {
                id: "question-1".to_owned(),
                replies: vec![QuestionReply {
                    question: COLOR.to_owned(),
                    answer: "blue".to_owned(),
                    files: Vec::new(),
                }],
                outcome: QuestionOutcome::Answered,
                line: format!("{COLOR} blue"),
                open: false,
            }
        );
    }

    #[test]
    fn answering_a_question_asks_the_daemon_once_with_trimmed_answers() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(
            &mut screen,
            page(vec![(t.clone(), vec![asked(1, &t, "q1")])], None, 1),
        );
        let tap = |answers: Option<QuestionAnswers>| Event::QuestionAnswerTapped {
            turn_id: t.id,
            request_id: "q1".to_owned(),
            answers,
            attachments: QuestionAttachments::new(),
        };
        // A blank answer keeps the card open, and a question is not a permission prompt.
        assert_eq!(screen.update(tap(Some(colors("  ")))), []);
        assert_eq!(
            screen.update(Event::PermissionAnswerTapped {
                turn_id: t.id,
                request_id: "q1".to_owned(),
                choice: PermissionChoice::Allow,
                message: None,
                scope: None,
            }),
            []
        );
        assert_eq!(
            screen.update(tap(Some(colors(" blue ")))),
            [Effect::AnswerQuestion {
                chat_id: chat.id,
                turn_id: t.id,
                request_id: "q1".to_owned(),
                answers: Some(colors("blue")),
                attachments: QuestionAttachments::new(),
            }]
        );
        assert!(matches!(
            view(&screen).turns[0].items[0],
            TurnItemView::QuestionPrompt {
                in_flight: true,
                can_respond: false,
                ..
            }
        ));
        assert_eq!(screen.update(tap(None)), [], "one answer at a time");
        // A failure frees the card; declining is then an answer of its own.
        screen.update(Event::PermissionAnswerFailed {
            turn_id: t.id,
            request_id: "q1".to_owned(),
            message: None,
        });
        assert!(matches!(
            screen.update(tap(None)).as_slice(),
            [Effect::AnswerQuestion { answers: None, .. }]
        ));
    }

    const SECRET: &str = "sk_live_hunter2hunter2";

    fn wants(id: i64, turn: &ChatTurn, request: &str, destination: Value) -> ChatEvent {
        event(
            id,
            turn,
            "secretRequested",
            json!({"kind": "secretRequested", "requestId": request, "name": "STRIPE_KEY",
                   "reason": "To test a **charge**", "destination": destination}),
        )
    }

    fn given(id: i64, turn: &ChatTurn, request: &str, outcome: Value, by: &str) -> ChatEvent {
        event(
            id,
            turn,
            "secretResolved",
            json!({"kind": "secretResolved", "requestId": request, "outcome": outcome, "by": by}),
        )
    }

    fn secret_prompt(v: &ChatView) -> (&SecretCardView, bool, bool) {
        let TurnItemView::SecretPrompt {
            card,
            in_flight,
            can_respond,
            ..
        } = &v.turns[0].items[0]
        else {
            panic!("expected a secret card, got {:?}", v.turns[0].items[0]);
        };
        (card, *in_flight, *can_respond)
    }

    #[test]
    fn a_secret_is_sent_once_and_what_was_typed_is_kept_nowhere() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let asked = page(
            vec![(t.clone(), vec![wants(1, &t, "s1", json!({"kind": "file"}))])],
            None,
            1,
        );
        open(&mut screen, asked.clone());
        let v = view(&screen);
        let (card, _, can_respond) = secret_prompt(&v);
        assert!(can_respond);
        assert_eq!(card.name, "STRIPE_KEY");
        assert_eq!(
            card.reason, "To test a **charge**",
            "the agent's words as they are"
        );
        assert!(
            card.destination.contains("24 hours"),
            "{}",
            card.destination
        );
        assert!(!card.can_save_unchecked);

        let tap = |value: &str| Event::SecretAnswerTapped {
            turn_id: t.id,
            request_id: "s1".to_owned(),
            answer: SecretAnswer::Save {
                value: value.to_owned(),
            },
        };
        assert!(!format!("{:?}", tap(SECRET)).contains(SECRET));
        assert_eq!(screen.update(tap("  ")), []);
        // Neither of the other answers takes it.
        let not_a_permission = screen.update(Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "s1".to_owned(),
            choice: PermissionChoice::Allow,
            message: None,
            scope: None,
        });
        assert_eq!(not_a_permission, []);

        // With no connection nothing is sent, and nothing waits to be.
        screen.set_online(false);
        assert_eq!(screen.update(tap(SECRET)), []);
        let v = view(&screen);
        let (card, in_flight, can_respond) = secret_prompt(&v);
        assert!(!in_flight && !can_respond);
        assert_eq!(card.problem.as_deref(), Some(SECRET_OFFLINE));
        screen.set_online(true);
        assert!(!format!("{:?}", screen.update(Event::Opened)).contains("AnswerSecret"));
        open(&mut screen, asked.clone());

        let effects = screen.update(tap(SECRET));
        assert_eq!(
            effects,
            [Effect::AnswerSecret {
                chat_id: chat.id,
                turn_id: t.id,
                request_id: "s1".to_owned(),
                answer: SecretAnswer::Save {
                    value: SECRET.to_owned()
                },
            }]
        );
        assert!(!format!("{effects:?}{screen:?}{:?}", view(&screen)).contains(SECRET));
        assert!(secret_prompt(&view(&screen)).1, "in flight");
        assert_eq!(screen.update(tap(SECRET)), [], "one answer at a time");

        // The connection drops: the card stays through the reload, and says it was not sent.
        let dropped = ClientFailure::new(FailureKind::Unreachable, "gone");
        screen.update(Event::SecretAnswerFailed {
            turn_id: t.id,
            request_id: "s1".to_owned(),
            problem: not_sent(&dropped, false),
        });
        open(&mut screen, asked);
        let v = view(&screen);
        let (card, in_flight, can_respond) = secret_prompt(&v);
        assert!(!in_flight && can_respond);
        let problem = card.problem.as_deref().unwrap_or_default();
        assert!(problem.starts_with("Not sent"), "{problem}");
        // Sent again by hand, never by itself.
        assert_eq!(screen.update(tap(SECRET)).len(), 1);
        assert_eq!(secret_prompt(&view(&screen)).0.problem, None);
        assert!(!format!("{screen:?}").contains(SECRET));
    }

    #[test]
    fn an_ended_secret_request_is_one_line_and_remove_deletes_its_file() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let id = ChatSecretId::new_v7();
        let file = json!({"kind": "file"});
        let server = json!(ot_client::domain::SecretDestination::McpServer {
            server_id: ot_client::domain::McpInstanceId::new_v7(),
            server: "github".to_owned(),
            field: ot_client::domain::McpField::Header("Authorization".to_owned()),
        });
        open(
            &mut screen,
            page(
                vec![(
                    t.clone(),
                    vec![
                        wants(1, &t, "s1", file.clone()),
                        given(
                            2,
                            &t,
                            "s1",
                            json!({"status": "saved", "fileId": id}),
                            "user",
                        ),
                        wants(3, &t, "s2", file.clone()),
                        given(4, &t, "s2", json!({"status": "declined"}), "user"),
                        wants(5, &t, "s3", file),
                        given(6, &t, "s3", json!({"status": "canceled"}), "cancel"),
                        wants(7, &t, "s4", server),
                        given(8, &t, "s4", json!({"status": "saved"}), "user"),
                    ],
                )],
                None,
                8,
            ),
        );
        let lines = |screen: &ConversationScreen| -> Vec<(String, SecretCardOutcome, bool)> {
            view(screen).turns[0]
                .items
                .iter()
                .filter_map(|item| match item {
                    TurnItemView::SecretResolved {
                        line,
                        outcome,
                        can_remove,
                        ..
                    } => Some((line.clone(), *outcome, *can_remove)),
                    _ => None,
                })
                .collect()
        };
        let line = |text: &str, outcome, removable| (text.to_owned(), outcome, removable);
        let want = |removable| {
            [
                line(
                    "Saved STRIPE_KEY for this thread",
                    SecretCardOutcome::Saved,
                    removable,
                ),
                line("Declined: STRIPE_KEY", SecretCardOutcome::Declined, false),
                line("Expired: STRIPE_KEY", SecretCardOutcome::Expired, false),
                line(
                    "Saved STRIPE_KEY in github",
                    SecretCardOutcome::Saved,
                    false,
                ),
            ]
        };
        assert_eq!(lines(&screen), want(false), "no file is known yet");
        assert_eq!(
            screen.update(Event::SecretRemoveTapped { secret_id: id }),
            []
        );

        started(&mut screen);
        let mut session = session_of(&chat);
        session.secrets = vec![ot_client::domain::ChatSecretFile {
            id,
            chat_id: chat.id,
            name: "STRIPE_KEY".to_owned(),
            path: "/s/STRIPE_KEY".to_owned(),
            created_at: ot_client::domain::UnixMillis(1),
            expires_at: ot_client::domain::UnixMillis(86_400_001),
            removed_at: None,
        }];
        stream(
            &mut screen,
            ChatStreamEvent::SessionChanged {
                session: session.clone(),
            },
        );
        assert_eq!(lines(&screen), want(true));
        assert_eq!(
            screen.update(Event::SecretRemoveTapped { secret_id: id }),
            [Effect::RemoveSecret { secret_id: id }]
        );
        session.secrets.clear();
        stream(&mut screen, ChatStreamEvent::SessionChanged { session });
        assert_eq!(lines(&screen), want(false));
    }

    #[test]
    fn a_secret_nobody_gave_expires_with_its_turn() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(
            &mut screen,
            page(
                vec![(t.clone(), vec![wants(1, &t, "s1", json!({"kind": "file"}))])],
                None,
                1,
            ),
        );
        started(&mut screen);
        assert_eq!(view(&screen).phase_label, "Waiting for your answer…");
        t.status = TurnStatus::Cancelled;
        screen.update(Event::TurnChanged { turn: t });
        let TurnItemView::SecretResolved { line, .. } = &view(&screen).turns[0].items[0] else {
            panic!("the card went");
        };
        assert_eq!(line, "Expired: STRIPE_KEY");
    }

    #[test]
    fn a_file_alone_answers_a_question_and_stays_on_the_answered_card() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(
            &mut screen,
            page(vec![(t.clone(), vec![asked(1, &t, "q1")])], None, 1),
        );
        let image = Attachment {
            id: AttachmentId::new_v7(),
            mime: ot_client::domain::AttachmentMime::Png,
            byte_size: 3,
            file_name: "shot.png".to_owned(),
            created_at: ot_client::domain::UnixMillis(1),
            turn_id: Some(t.id),
        };
        let attachments = QuestionAttachments::from([(COLOR.to_owned(), vec![image.id])]);
        let effects = screen.update(Event::QuestionAnswerTapped {
            turn_id: t.id,
            request_id: "q1".to_owned(),
            answers: Some(QuestionAnswers::new()),
            attachments: attachments.clone(),
        });
        assert_eq!(
            effects,
            [Effect::AnswerQuestion {
                chat_id: chat.id,
                turn_id: t.id,
                request_id: "q1".to_owned(),
                answers: Some(colors("")),
                attachments,
            }]
        );
        let mut event = answered(2, &t, "q1", json!({COLOR: ""}), "user");
        event.payload["files"] = json!({ COLOR: [image] });
        let generation = screen.stream_generation;
        let effects = screen.update(Event::Streamed {
            generation,
            item: ChatStreamEvent::Event { event },
        });
        assert!(
            effects.contains(&Effect::LoadAttachment { id: image.id }),
            "{effects:?}"
        );
        let TurnItemView::QuestionResolved { replies, line, .. } = &view(&screen).turns[0].items[0]
        else {
            panic!("expected the answered card");
        };
        assert_eq!(replies[0].files[0].file_name, "shot.png");
        assert_eq!(*line, format!("{COLOR} shot.png"));
    }

    #[test]
    fn a_question_left_open_or_declined_says_how_it_ended() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            asked(1, &t, "q1"),
            answered(2, &t, "q1", Value::Null, "user"),
            asked(3, &t, "q2"),
            answered(4, &t, "q2", Value::Null, "cancel"),
            asked(5, &t, "q3"),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 5));
        let outcomes = |screen: &ConversationScreen| -> Vec<Option<QuestionOutcome>> {
            view(screen).turns[0]
                .items
                .iter()
                .map(|item| match item {
                    TurnItemView::QuestionResolved {
                        outcome, replies, ..
                    } => {
                        assert!(replies.iter().all(|r| r.answer.is_empty()));
                        Some(*outcome)
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            outcomes(&screen),
            [
                Some(QuestionOutcome::Declined),
                Some(QuestionOutcome::Cancelled),
                None
            ]
        );
        t.status = TurnStatus::Interrupted;
        screen.update(Event::TurnChanged { turn: t });
        assert_eq!(outcomes(&screen)[2], Some(QuestionOutcome::Interrupted));
    }

    #[test]
    fn permission_summaries_name_what_the_call_does() {
        let sum = |tool: &str, input: Value, desc: Option<&str>, base: Option<&str>| {
            permission_summary(tool, &input, desc, base)
        };
        assert_eq!(
            sum(
                "Bash",
                json!({"command": "cargo test\n  -p x"}),
                Some("d"),
                None
            ),
            "cargo test\n  -p x"
        );
        let base = Some("/work/apex/");
        for tool in ["Edit", "Write", "MultiEdit"] {
            assert_eq!(
                sum(
                    tool,
                    json!({"file_path": "/work/apex/src/lib.rs"}),
                    None,
                    base
                ),
                "src/lib.rs"
            );
        }
        assert_eq!(
            sum("Edit", json!({"file_path": "/etc/hosts"}), None, base),
            "/etc/hosts"
        );
        assert_eq!(
            sum(
                "Edit",
                json!({"file_path": "/work/apex/src/lib.rs"}),
                None,
                None
            ),
            "/work/apex/src/lib.rs"
        );
        assert_eq!(
            sum(
                "NotebookEdit",
                json!({"notebook_path": "/work/apex/a.ipynb"}),
                None,
                base
            ),
            "a.ipynb"
        );
        assert_eq!(
            sum(
                "WebFetch",
                json!({"url": "https://example.com/x", "prompt": "p"}),
                None,
                base
            ),
            "https://example.com/x"
        );
        // Any other tool: the agent's description, else compact JSON cut short.
        assert_eq!(
            sum("mcp__x__do", json!({"a": 1}), Some("  Does it "), None),
            "Does it"
        );
        assert_eq!(sum("mcp__x__do", json!({"a": 1}), None, None), "{\"a\":1}");
        let long = sum("Other", json!({"a": "x".repeat(300)}), None, None);
        assert!(long.starts_with("{\"a\":\"xxx") && long.contains("more characters"));
        assert!(long.chars().count() < 160);
        // A known tool without its field falls back too.
        assert_eq!(sum("Bash", json!({}), Some("Run it"), None), "Run it");
        assert_eq!(sum("Edit", json!({}), None, None), "{}");
    }

    #[test]
    fn stop_asks_the_daemon_once_the_turn_is_not_already_stopping() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut running = turn(chat.id, 1, TurnStatus::Running, "go");
        open(&mut screen, page(vec![(running.clone(), vec![])], None, 1));
        assert_eq!(
            screen.update(Event::StopTapped),
            [Effect::CancelChat { chat_id: chat.id }]
        );
        running.cancel_requested_at = Some(UnixMillis(5));
        screen.update(Event::TurnChanged {
            turn: running.clone(),
        });
        assert!(!view(&screen).can_stop);
        assert_eq!(screen.update(Event::StopTapped), []);
        running.status = TurnStatus::Cancelled;
        screen.update(Event::TurnChanged { turn: running });
        let v = view(&screen);
        assert_eq!(v.turns[0].status_label, "Stopped");
        assert!(!screen.has_open_turn());
    }

    #[test]
    fn load_earlier_prepends_older_turns_and_ends_at_the_first_turn() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let newer = turn(chat.id, 3, TurnStatus::Completed, "three");
        open(&mut screen, page(vec![(newer, vec![])], Some(3), 10));
        let effects = screen.update(Event::LoadEarlier);
        assert_eq!(
            effects,
            [Effect::LoadConversation {
                chat_id: chat.id,
                before: Some(3),
                generation: 2
            }]
        );
        assert_eq!(screen.update(Event::LoadEarlier), [], "one at a time");
        let two = turn(chat.id, 2, TurnStatus::Completed, "two");
        let one = turn(chat.id, 1, TurnStatus::Completed, "one");
        let effects = screen.update(Event::Loaded {
            generation: 2,
            before: Some(3),
            chat: None,
            page: page(vec![(one, vec![]), (two, vec![])], None, 10),
        });
        assert_eq!(effects, [], "earlier pages do not resubscribe");
        let v = view(&screen);
        assert_eq!(
            v.turns
                .iter()
                .map(|t| t.prompt.as_str())
                .collect::<Vec<_>>(),
            ["one", "two", "three"]
        );
        assert!(!v.can_load_earlier);
    }

    #[test]
    fn a_new_chat_adopts_the_chat_its_first_send_created_and_follows_it() {
        let mut screen = ConversationScreen::new(None, None);
        screen.set_online(true);
        assert_eq!(screen.update(Event::Opened), [Effect::UnsubscribeChat]);
        let v = view(&screen);
        assert!(v.is_new);
        assert_eq!(v.title, "New thread");
        assert_eq!(
            v.empty_message.as_deref(),
            Some("What would you like to work on?")
        );

        let created = chat("Fix the build", 5, false);
        let first = turn(created.id, 1, TurnStatus::Running, "fix the build");
        let effects = screen.update(Event::Sent {
            sent: Box::new(ChatSent {
                chat: created.clone(),
                turn: first,
                queued: false,
            }),
        });
        assert_eq!(
            effects,
            [Effect::SubscribeChat {
                chat_id: created.id,
                since: Some(0),
                generation: 1,
                delay: Duration::ZERO
            }]
        );
        let v = view(&screen);
        assert!(!v.is_new);
        assert_eq!(v.title, "Fix the build");
        assert_eq!(v.turns.len(), 1);
        assert_eq!(v.chat_id, Some(created.id.to_string()));
    }

    #[test]
    fn a_sends_late_answer_does_not_put_a_running_turn_back_to_queued() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let running = turn(chat.id, 1, TurnStatus::Running, "go");
        let mut queued = running.clone();
        queued.status = TurnStatus::Queued;
        let events = vec![requested(
            1,
            &running,
            "r1",
            "Bash",
            json!({"command": "ls"}),
        )];
        open(&mut screen, page(vec![(running, events)], None, 1));
        screen.update(Event::Sent {
            sent: Box::new(ChatSent {
                chat,
                turn: queued,
                queued: false,
            }),
        });
        assert!(prompt_of(&view(&screen).turns[0].items[0]).3);
    }

    #[test]
    fn the_stream_resubscribes_after_it_ends_and_turn_events_keep_the_thread_in_step() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        open(&mut screen, page(vec![], None, 4));
        started(&mut screen);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let added = ChatEvent {
            id: 5,
            chat_id: chat.id,
            turn_id: Some(t.id),
            kind: "turnAdded".to_owned(),
            payload: json!({"turn": t}),
            at: UnixMillis(5),
        };
        stream(&mut screen, ChatStreamEvent::Event { event: added });
        assert_eq!(view(&screen).turns.len(), 1);
        let mut done = t.clone();
        done.status = TurnStatus::Completed;
        let updated = ChatEvent {
            id: 6,
            kind: "turnUpdated".to_owned(),
            payload: json!({"turn": done}),
            ..event(6, &t, "x", json!({}))
        };
        stream(&mut screen, ChatStreamEvent::Event { event: updated });
        assert_eq!(view(&screen).turns[0].status_label, "Done");
        let removed = ChatEvent {
            kind: "turnRemoved".to_owned(),
            payload: json!({"turnId": t.id}),
            ..event(7, &t, "x", json!({}))
        };
        stream(&mut screen, ChatStreamEvent::Event { event: removed });
        assert!(view(&screen).turns.is_empty());

        let generation = screen.stream_generation;
        let effects = screen.update(Event::StreamEnded { generation });
        assert_eq!(
            effects,
            [Effect::SubscribeChat {
                chat_id: chat.id,
                since: Some(7),
                generation: generation + 1,
                delay: RESUBSCRIBE_DELAY
            }]
        );
        assert_eq!(
            screen.update(Event::StreamEnded { generation }),
            [],
            "stale"
        );
    }

    #[test]
    fn continue_on_is_offered_to_an_idle_thread_with_a_linked_machine_and_a_move_makes_it_read_only()
     {
        use ot_client::{ChatContinuation, ContinuationDirection, ContinueResult};
        let chat = chat("c", 1, false);
        let known = |machines: &[&str]| Event::ContinueOn {
            chat_id: None,
            event: continue_on::Event::Known(Ok(continue_on::Known {
                continuation: None,
                machines: machines.iter().map(|m| (*m).to_owned()).collect(),
            })),
        };

        // A running turn: not offered.
        let mut running = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(&mut running, page(vec![(t, vec![])], Some(1), 2));
        started(&mut running);
        running.update(known(&["studio"]));
        assert!(!view(&running).can_continue_on, "a running thread");

        // An idle thread with no linked machine: not offered.
        let mut idle = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        open(&mut idle, page(vec![(t, vec![])], Some(1), 2));
        started(&mut idle);
        idle.update(known(&[]));
        assert!(!view(&idle).can_continue_on, "no linked machine");

        // With one, it is; the picker asks the daemon, and a move turns the composer into the
        // banner and opens the new thread.
        idle.update(known(&["studio"]));
        assert!(view(&idle).can_continue_on);
        let effects = idle.update(Event::ContinueOn {
            chat_id: None,
            event: continue_on::Event::Input(continue_on::ContinueOnInput::Open),
        });
        assert_eq!(effects, [Effect::LoadContinueTargets { chat_id: chat.id }]);
        assert!(view(&idle).continue_on.is_some());
        let new_chat = ChatId::new_v7();
        idle.update(Event::ContinueOn {
            chat_id: Some(chat.id),
            event: continue_on::Event::Moved {
                machine: "studio".to_owned(),
                outcome: Ok(ContinueResult {
                    continuation: ChatContinuation {
                        chat_id: chat.id,
                        direction: ContinuationDirection::To,
                        machine: "studio".to_owned(),
                        environment: "Studio".to_owned(),
                        other_chat_id: new_chat,
                        at: ot_client::domain::UnixMillis(1),
                    },
                    new_chat_id: new_chat,
                    link: format!("openthrottle://chat/{new_chat}?machine=studio"),
                }),
            },
        });
        let v = view(&idle);
        assert!(v.continue_on.is_none() && !v.can_continue_on);
        let bar = v.continued.expect("the banner");
        assert_eq!(bar.message, "Continued on Studio");
        assert!(bar.url.contains(&new_chat.to_string()));
        assert!(!v.composer.can_send, "the old thread takes no message");
        assert!(idle.take_continue_open().is_some());
    }

    #[test]
    fn offline_the_conversation_keeps_its_thread_and_refuses_actions() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(&mut screen, page(vec![(t.clone(), vec![])], Some(1), 2));
        started(&mut screen);
        screen.set_online(false);
        let v = view(&screen);
        assert!(v.stale && !v.can_stop && !v.can_load_earlier);
        assert_eq!(v.stop_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(v.turns.len(), 1);
        assert_eq!(screen.update(Event::StopTapped), []);
        assert_eq!(screen.update(Event::Refresh), []);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::Refresh).len(),
            3,
            "the thread, its changes and where it was moved"
        );
    }

    #[test]
    fn a_snapshot_restores_the_thread_offline_and_the_first_load_replaces_it() -> anyhow::Result<()>
    {
        let chat = chat("c", 1, false);
        let known = ChatListItem {
            detail: Default::default(),
            chat: chat.clone(),
            running: false,
            attention: ot_client::domain::ChatAttention::Idle,
        };
        let mut screen = ConversationScreen::new(Some(chat.id), Some(&known));
        assert_eq!(screen.snapshot(), None, "nothing is cached before a load");
        screen.set_online(true);
        let kept = turn(chat.id, 1, TurnStatus::Completed, "kept");
        let gone = turn(chat.id, 2, TurnStatus::Completed, "gone");
        open(
            &mut screen,
            page(
                vec![
                    (kept.clone(), vec![text(3, &kept, "hello")]),
                    (gone.clone(), vec![text(4, &gone, "bye")]),
                ],
                None,
                4,
            ),
        );
        screen.session = Some(session_of(&chat));
        let snapshot = screen
            .snapshot()
            .ok_or_else(|| anyhow::anyhow!("a loaded chat snapshots"))?;
        assert_eq!(snapshot.cursor, 4);
        assert_eq!(snapshot.turns[0].events, [text(3, &kept, "hello")]);

        // A restart, offline: the cached thread shows, stale, with its drawer.
        let json = serde_json::to_string(&snapshot)?;
        let mut restored = ConversationScreen::new(Some(chat.id), None);
        restored.restore(serde_json::from_str(&json)?);
        let v = view(&restored);
        assert!(v.stale);
        assert_eq!(v.title, "c");
        assert_eq!(v.turns.len(), 2);
        assert!(matches!(&v.turns[0].items[..], [TurnItemView::Text { .. }]));
        assert!(v.drawer.is_some());
        assert_eq!(restored.snapshot(), Some(snapshot.clone()));

        // Another chat's snapshot is not shown.
        let mut other = ConversationScreen::new(Some(ChatId::new_v7()), None);
        other.restore(snapshot);
        assert!(other.chat().is_none() && view(&other).turns.is_empty());

        // Online, the daemon's answer replaces the cache: a turn removed meanwhile is gone.
        restored.set_online(true);
        let effects = open(&mut restored, page(vec![(kept, vec![])], None, 9));
        assert!(matches!(
            &effects[..],
            [Effect::SubscribeChat { since: Some(9), .. }]
        ));
        let v = view(&restored);
        assert_eq!(v.turns.len(), 1);
        assert_eq!(v.turns[0].prompt, "kept");
        Ok(())
    }

    #[test]
    fn a_snapshot_keeps_the_newest_turns_and_points_earlier_at_the_rest() {
        let chat = chat("c", 1, false);
        let known = ChatListItem {
            detail: Default::default(),
            chat: chat.clone(),
            running: false,
            attention: ot_client::domain::ChatAttention::Idle,
        };
        let mut screen = ConversationScreen::new(Some(chat.id), Some(&known));
        screen.set_online(true);
        let count = i64::try_from(CACHED_TURNS).unwrap_or(0) + 5;
        let turns = (1..=count)
            .map(|seq| (turn(chat.id, seq, TurnStatus::Completed, "p"), Vec::new()))
            .collect();
        open(&mut screen, page(turns, None, 1));
        let snapshot = screen.snapshot();
        let snapshot = snapshot.as_ref();
        assert_eq!(snapshot.map(|s| s.turns.len()), Some(CACHED_TURNS));
        assert_eq!(snapshot.and_then(|s| s.earlier), Some(6));
        assert_eq!(snapshot.map(|s| s.turns[0].turn.seq), Some(6));
    }

    fn agent_session(
        chat: &Chat,
        seq: i64,
        after_turn_seq: i64,
        session_id: Option<&str>,
        end: Option<ot_client::domain::AgentSessionEnd>,
    ) -> AgentSession {
        AgentSession {
            chat_id: chat.id,
            seq,
            session_id: session_id.map(str::to_owned),
            after_turn_seq,
            started_at: UnixMillis(seq),
            ended_at: end.map(|_| UnixMillis(seq + 1)),
            end_reason: end,
            summary: None,
            compact_turn_seq: None,
            driver: String::new(),
        }
    }

    #[test]
    fn a_new_session_draws_a_divider_and_the_menu_follows_what_can_run() {
        use crate::session_commands::SessionDividerKind;
        use ot_client::domain::AgentSessionEnd;

        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let one = turn(chat.id, 1, TurnStatus::Completed, "hello");
        let mut first = page(vec![(one.clone(), Vec::new())], None, 1);
        first.agent_sessions = vec![agent_session(&chat, 1, 0, Some("s-1"), None)];
        open(&mut screen, first);
        started(&mut screen);
        let enabled = |screen: &ConversationScreen| {
            view(screen)
                .session_actions
                .iter()
                .map(|a| (a.command, a.enabled))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            enabled(&screen),
            [
                (SessionCommand::Clear, true),
                (SessionCommand::Compact, true),
                (SessionCommand::Restart, true),
                (SessionCommand::Fork, true)
            ]
        );

        // Clearing asks the daemon once, and nothing else runs meanwhile.
        let effects = screen.update(Event::SessionCommandTapped(SessionCommand::Clear));
        assert!(matches!(
            effects.as_slice(),
            [Effect::RunSessionCommand {
                command: SessionCommand::Clear,
                ..
            }]
        ));
        assert!(enabled(&screen).iter().all(|(_, on)| !on));
        assert!(
            screen
                .update(Event::SessionCommandTapped(SessionCommand::Restart))
                .is_empty()
        );

        // The change arrives (as the answer, then again on the stream): one divider, trailing.
        let ended = agent_session(&chat, 1, 0, Some("s-1"), Some(AgentSessionEnd::Cleared));
        let begun = agent_session(&chat, 2, 1, None, None);
        screen.update(Event::SessionCommandDone {
            change: Some(AgentSessionChange {
                ended: ended.clone(),
                started: begun.clone(),
            }),
        });
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: ChatEvent {
                    id: 2,
                    chat_id: chat.id,
                    turn_id: None,
                    kind: "agentSessionStarted".to_owned(),
                    payload: json!({"ended": ended, "started": begun}),
                    at: UnixMillis(2),
                },
            },
        );
        let shown = view(&screen);
        assert_eq!(shown.turns[0].divider, None);
        assert_eq!(
            shown
                .trailing_divider
                .as_ref()
                .map(|d| (d.kind, d.label.as_str())),
            Some((SessionDividerKind::Cleared, "Context cleared"))
        );
        // A fresh session has nothing to compact or restart until a turn reports its id.
        assert_eq!(
            enabled(&screen),
            [
                (SessionCommand::Clear, true),
                (SessionCommand::Compact, false),
                (SessionCommand::Restart, false),
                (SessionCommand::Fork, false)
            ]
        );

        // The next turn moves the divider above it and gives the session its id.
        let two = turn(chat.id, 2, TurnStatus::Running, "fresh");
        for (id, kind, payload) in [
            (3, "turnAdded", json!({"turn": two})),
            (
                4,
                "sessionStarted",
                json!({"kind": "sessionStarted", "sessionId": "s-2"}),
            ),
        ] {
            stream(
                &mut screen,
                ChatStreamEvent::Event {
                    event: event(id, &two, kind, payload),
                },
            );
        }
        let shown = view(&screen);
        assert_eq!(shown.trailing_divider, None);
        assert_eq!(
            shown.turns[1].divider.as_ref().map(|d| d.kind),
            Some(SessionDividerKind::Cleared)
        );
        assert_eq!(screen.resume_session(), Some("s-2"));
        // While it runs, the menu says why it waits; a fork leaves the running turn out.
        assert!(view(&screen).session_actions.iter().all(|a| {
            let forks = a.command == SessionCommand::Fork;
            a.enabled == forks && a.disabled_reason.is_none() == forks
        }));
    }

    #[test]
    fn a_delegated_child_shows_as_a_card_and_its_prompt_is_answered_from_the_parent() {
        use ot_client::domain::{ChatAttention, ChildState};

        let parent = chat("c", 1, false);
        let child = chat("Write the docs", 2, false);
        let mut screen = with_clock(online(&parent), 1_000);
        let t = turn(parent.id, 1, TurnStatus::Running, "coordinate");
        open(&mut screen, page(vec![(t.clone(), Vec::new())], None, 0));
        // The stream's start also reads the Agents list.
        let generation = screen.stream_generation;
        let effects = screen.update(Event::StreamStarted { generation });
        assert!(effects.contains(&Effect::LoadChildren {
            chat_id: parent.id,
            generation
        }));

        let started = ChildStarted {
            child_chat_id: child.id,
            title: "Write the docs".to_owned(),
            driver: "codex".to_owned(),
            model: Some("gpt-6-luna".to_owned()),
            target: DelegateTarget::NewWorktree {
                base: None,
                branch: Some("docs".to_owned()),
            },
        };
        let effects = screen.update(Event::Streamed {
            generation,
            item: ChatStreamEvent::Event {
                event: event(
                    1,
                    &t,
                    CHILD_STARTED_EVENT,
                    serde_json::to_value(&started).unwrap_or_default(),
                ),
            },
        });
        assert!(matches!(effects.as_slice(), [Effect::LoadChildren { .. }]));
        let v = view(&screen);
        assert_eq!(
            v.turns[0].items[0],
            TurnItemView::Child {
                chat_id: child.id.to_string(),
                title: "Write the docs".to_owned(),
                detail: "codex · gpt-6-luna · new worktree (docs)".to_owned(),
            }
        );

        let child_turn = ChatTurnId::new_v7();
        let ask = |id: i64, event: ChatAgentEvent| {
            let request = ChildRequest {
                child_chat_id: child.id,
                child_title: "Write the docs".to_owned(),
                child_turn_id: child_turn,
                event,
            };
            ChatStreamEvent::Event {
                event: super::tests::event(
                    id,
                    &t,
                    CHILD_REQUEST_EVENT,
                    serde_json::to_value(&request).unwrap_or_default(),
                ),
            }
        };
        stream(
            &mut screen,
            ask(
                2,
                ChatAgentEvent::PermissionRequested {
                    request_id: "r1".to_owned(),
                    tool: "Bash".to_owned(),
                    input: json!({"command": "cargo doc"}),
                    description: None,
                    blocked_path: None,
                },
            ),
        );
        let v = view(&screen);
        let TurnItemView::ChildAsk {
            label,
            summary,
            can_respond,
            outcome,
            ..
        } = &v.turns[0].items[1]
        else {
            panic!("a child ask: {:?}", v.turns[0].items);
        };
        assert_eq!(label, "Write the docs asks to use Bash");
        assert_eq!(summary, "cargo doc");
        assert!(*can_respond && outcome.is_none());

        // The answer goes to the child, once.
        let tap = Event::ChildPermissionAnswerTapped {
            child_chat_id: child.id,
            child_turn_id: child_turn,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::Allow,
        };
        assert_eq!(
            screen.update(tap.clone()),
            [Effect::RespondPermission {
                chat_id: child.id,
                turn_id: child_turn,
                request_id: "r1".to_owned(),
                choice: PermissionChoice::Allow,
                message: None,
                rule: None,
            }]
        );
        assert!(screen.update(tap).is_empty());
        stream(
            &mut screen,
            ask(
                3,
                ChatAgentEvent::PermissionResolved {
                    request_id: "r1".to_owned(),
                    decision: PermissionAnswer::Allow,
                    by: PermissionResolvedBy::User,
                },
            ),
        );
        assert!(matches!(
            &view(&screen).turns[0].items[1],
            TurnItemView::ChildAsk { outcome: Some(o), can_respond: false, .. } if o == "Allowed"
        ));

        // The drawer lists the children once the session and the list are read.
        screen.update(Event::SessionLoaded {
            generation,
            session: session_of(&parent),
        });
        screen.update(Event::ChildrenLoaded {
            generation,
            children: vec![ChatChild {
                item: ChatListItem {
                    detail: Default::default(),
                    chat: child.clone(),
                    running: true,
                    attention: ChatAttention::NeedsApproval,
                },
                state: ChildState::Waiting,
                outcome: None,
            }],
        });
        let agents = view(&screen)
            .drawer
            .and_then(|d| d.agents)
            .unwrap_or_default();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].chat_id, child.id.to_string());
        assert_eq!(agents[0].state_label, "Needs you");
        assert_eq!(agents[0].tone, Tone::Warning);
    }

    fn session_of(chat: &Chat) -> ChatSession {
        ChatSession {
            chat_id: chat.id,
            ..crate::drawer::tests::session()
        }
    }

    #[test]
    fn the_queue_has_a_heading_numbered_rows_and_labelled_actions() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let running = turn(chat.id, 1, TurnStatus::Running, "long job");
        let first = turn(chat.id, 2, TurnStatus::Queued, "then this");
        let second = turn(chat.id, 3, TurnStatus::Queued, "and this");
        open(
            &mut screen,
            page(
                vec![(running, vec![]), (first, vec![]), (second, vec![])],
                None,
                3,
            ),
        );
        started(&mut screen);
        let v = view(&screen);
        let header = v.queue_header.expect("a heading while messages wait");
        assert_eq!(
            (header.title.as_str(), header.count.as_str()),
            ("Queued", "2")
        );
        assert_eq!(header.summary, "sent in order when this turn ends");
        let row = &v.queued[1];
        assert_eq!(row.number, 2);
        assert_eq!(row.sends_label, "Sends after this turn");
        assert!(!row.edit_hint.is_empty() && !row.remove_hint.is_empty());
        assert_eq!(
            (
                row.edit_label.as_str(),
                row.remove_label.as_str(),
                row.send_now_label.as_str()
            ),
            ("Edit", "Remove", "Send now")
        );
        assert!(row.can_edit && row.can_remove && row.can_send_now);
        assert!(row.send_now_hint.contains("Stop"));
    }

    #[test]
    fn a_queue_with_nothing_running_says_it_is_paused_and_an_empty_one_has_no_heading() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let failed = turn(chat.id, 1, TurnStatus::Failed, "long job");
        let waiting = turn(chat.id, 2, TurnStatus::Queued, "left over");
        open(
            &mut screen,
            page(vec![(failed, vec![]), (waiting, vec![])], None, 3),
        );
        started(&mut screen);
        let header = view(&screen).queue_header.expect("heading");
        assert_eq!(header.summary, "paused");
        assert_eq!(view(&screen).queued[0].sends_label, "Paused");
        let mut empty = online(&chat);
        open(&mut empty, page(Vec::new(), None, 0));
        assert!(view(&empty).queue_header.is_none());
    }

    #[test]
    fn a_pending_permission_card_says_what_it_wants_why_and_for_how_long() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 131_000);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![requested(2, &t, "r1", "Bash", json!({"command": "ls -la"}))];
        open(&mut screen, page(vec![(t, events)], None, 2));
        started(&mut screen);
        let v = view(&screen);
        let TurnItemView::PermissionPrompt { card, .. } = &v.turns[0].items[0] else {
            panic!("prompt");
        };
        assert_eq!(card.title, "Run this command?");
        assert_eq!(card.why, "Runs a thing");
        assert_eq!(card.waiting_label, "Waiting 2 minutes");
        assert_eq!(
            (
                card.allow_label.as_str(),
                card.allow_key.as_str(),
                card.deny_label.as_str(),
                card.deny_key.as_str()
            ),
            ("Allow once", "1", "Deny", "3")
        );
    }

    #[test]
    fn the_card_offers_always_allow_as_key_two_with_the_rule_it_makes() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            requested(
                2,
                &t,
                "r1",
                "Bash",
                json!({"command": "cargo test -p ot-chat"}),
            ),
            requested(3, &t, "r2", "Bash", json!({"command": "rm -rf build"})),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 3));
        started(&mut screen);
        let v = view(&screen);
        let cards: Vec<&PermissionCardView> = v.turns[0]
            .items
            .iter()
            .filter_map(|item| match item {
                TurnItemView::PermissionPrompt { card, .. } => Some(card),
                _ => None,
            })
            .collect();
        assert_eq!(
            (cards[0].always_label.as_str(), cards[0].always_key.as_str()),
            ("Always allow cargo test in this thread", "2")
        );
        // No safe rule for a destructive command: no button, no key.
        assert_eq!(
            (cards[1].always_label.as_str(), cards[1].always_key.as_str()),
            ("", "")
        );

        // The tap sends the always choice, once.
        let tap = Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AlwaysAllow,
            message: Some("ignored".to_owned()),
            scope: None,
        };
        assert_eq!(
            screen.update(tap.clone()),
            [Effect::RespondPermission {
                chat_id: chat.id,
                turn_id: t.id,
                request_id: "r1".to_owned(),
                choice: PermissionChoice::AlwaysAllow,
                message: None,
                rule: None,
            }]
        );
        assert!(screen.update(tap).is_empty());
    }

    /// A chat an automation made.
    fn automation_chat(automation: ot_client::domain::AutomationId) -> Chat {
        let mut chat = chat("c", 1, false);
        chat.automation_id = Some(automation);
        chat
    }

    /// `chat`'s thread, online, opened on `turns`, and the effects of the load.
    fn automated(
        chat: &Chat,
        turns: Vec<(ChatTurn, Vec<ChatEvent>)>,
        last: i64,
    ) -> (ConversationScreen, Vec<Effect>) {
        let known = ChatListItem {
            detail: Default::default(),
            chat: chat.clone(),
            running: true,
            attention: ot_client::domain::ChatAttention::NeedsApproval,
        };
        let mut screen = ConversationScreen::new(Some(chat.id), Some(&known));
        screen.set_online(true);
        let effects = open(&mut screen, page(turns, None, last));
        (screen, effects)
    }

    /// The offer `chat.permission.automationOffer` makes for `git log --oneline` on Claude.
    fn offer(automation: ot_client::domain::AutomationId) -> AutomationGrantOffer {
        let rule = |kind, value: &str| RuleSpec {
            tool: "Bash".to_owned(),
            kind,
            value: value.to_owned(),
        };
        AutomationGrantOffer {
            automation_id: automation,
            automation_name: "Daily poster".to_owned(),
            driver_name: "Claude Code".to_owned(),
            scopes: vec![
                ot_client::AutomationGrantScope {
                    rule: rule(
                        ot_client::domain::RuleKind::ExactCommand,
                        "git log --oneline",
                    ),
                    entry: "git log --oneline".to_owned(),
                    effective: None,
                },
                ot_client::AutomationGrantScope {
                    rule: rule(ot_client::domain::RuleKind::Command, "git log"),
                    entry: "git log *".to_owned(),
                    effective: None,
                },
            ],
            refused: None,
            full: false,
            max: 20,
        }
    }

    fn prompt_card(screen: &ConversationScreen) -> PermissionCardView {
        view(screen).turns[0]
            .items
            .iter()
            .find_map(|item| match item {
                TurnItemView::PermissionPrompt { card, .. } => Some(card.clone()),
                _ => None,
            })
            .expect("a pending card")
    }

    fn automation_offered(
        screen: &mut ConversationScreen,
        t: &ChatTurn,
        offer: AutomationGrantOffer,
    ) {
        screen.update(Event::AutomationOfferLoaded {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            offer: Some(offer),
        });
    }

    #[test]
    fn an_automationd_turn_s_card_offers_allow_on_every_run_as_key_four() {
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 1, TurnStatus::Running, "post");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log --oneline"}));
        let (mut screen, effects) = automated(&chat, vec![(t.clone(), vec![ask])], 1);
        // The daemon is asked once what the request may add to the automation.
        let asked: Vec<&Effect> = effects
            .iter()
            .filter(|e| matches!(e, Effect::LoadAutomationOffer { .. }))
            .collect();
        assert_eq!(
            asked,
            [&Effect::LoadAutomationOffer {
                chat_id: chat.id,
                turn_id: t.id,
                request_id: "r1".to_owned(),
            }]
        );
        assert!(
            !screen
                .update(Event::Refresh)
                .iter()
                .any(|e| matches!(e, Effect::LoadAutomationOffer { .. })),
            "asked once"
        );
        // Until it answers, the card has no fourth answer.
        assert_eq!(prompt_card(&screen).automation, None);

        automation_offered(&mut screen, &t, offer(automation));
        let card = prompt_card(&screen);
        let keys: Vec<&str> = card.answers.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(keys, ["1", "2", "3", "4"]);
        let row = &card.answers[3];
        assert_eq!(
            (row.choice, row.label.as_str(), row.detail.as_str()),
            (
                PermissionChoice::AllowOnAutomation,
                "Allow on every run of Daily poster",
                "On every run. Pick how much"
            )
        );
        let choice = card.automation.expect("the automation choice");
        assert_eq!(choice.automation_id, automation.to_string());
        let scopes: Vec<(&str, &str, &str)> = choice
            .scopes
            .iter()
            .map(|s| (s.label.as_str(), s.pattern.as_str(), s.entry.as_str()))
            .collect();
        assert_eq!(
            scopes,
            [
                ("This exact command", "", "git log --oneline"),
                ("Any", "git log *", "git log *"),
            ]
        );
        // The default is the widest the agent takes: the family.
        assert_eq!(choice.default_scope, 1);
        assert!(choice.can_choose);
        assert_eq!(
            (choice.disabled_reason, choice.refused_reason),
            (None, None)
        );

        // Its key adds the default scope; a pick adds the one picked.
        let tap = |scope| Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AllowOnAutomation,
            message: None,
            scope,
        };
        let effects = screen.update(tap(Some(0)));
        let [
            Effect::RespondPermission {
                choice: PermissionChoice::AllowOnAutomation,
                rule: Some(rule),
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("an answer on the automation: {effects:?}");
        };
        assert_eq!(rule.value, "git log --oneline");
        assert!(screen.update(tap(None)).is_empty(), "answered once");
    }

    #[test]
    fn the_key_adds_the_widest_scope_and_a_widened_one_says_what_it_allows() {
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 1, TurnStatus::Running, "post");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log --oneline"}));
        let (mut screen, _) = automated(&chat, vec![(t.clone(), vec![ask])], 1);
        let mut widened = offer(automation);
        widened.driver_name = "Copilot".to_owned();
        widened.scopes[1].effective = Some("git *".to_owned());
        automation_offered(&mut screen, &t, widened);
        let choice = prompt_card(&screen).automation.expect("choice");
        assert_eq!(choice.scopes[0].widened, None);
        assert_eq!(
            choice.scopes[1].widened.as_deref(),
            Some("On Copilot this allows every `git` command")
        );
        let effects = screen.update(Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AllowOnAutomation,
            message: None,
            scope: None,
        });
        let [
            Effect::RespondPermission {
                rule: Some(rule), ..
            },
        ] = effects.as_slice()
        else {
            panic!("an answer: {effects:?}");
        };
        assert_eq!(
            (rule.kind, rule.value.as_str()),
            (ot_client::domain::RuleKind::Command, "git log")
        );
    }

    #[test]
    fn a_refused_command_shows_the_reason_and_a_full_list_disables_the_choice() {
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 1, TurnStatus::Running, "post");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log --oneline"}));
        let (mut screen, _) = automated(&chat, vec![(t.clone(), vec![ask])], 1);
        let tap = Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AllowOnAutomation,
            message: None,
            scope: None,
        };

        let mut refused = offer(automation);
        refused.scopes.clear();
        refused.refused = Some("a shell operator joins several commands".to_owned());
        automation_offered(&mut screen, &t, refused);
        let card = prompt_card(&screen);
        assert_eq!(card.answers.len(), 3, "no fourth row");
        let choice = card.automation.expect("choice");
        assert_eq!(
            choice.refused_reason.as_deref(),
            Some("Can't allow this on every run: a shell operator joins several commands")
        );
        assert!(!choice.can_choose && choice.key.is_empty());
        assert!(screen.update(tap.clone()).is_empty());

        let mut full = offer(automation);
        full.full = true;
        automation_offered(&mut screen, &t, full);
        let card = prompt_card(&screen);
        assert_eq!(card.answers.len(), 3);
        let choice = card.automation.expect("choice");
        assert_eq!(
            choice.disabled_reason.as_deref(),
            Some("This automation already allows 20 commands; remove one in the automation editor")
        );
        assert_eq!(choice.refused_reason, None);
        assert!(!choice.can_choose && choice.key.is_empty());
        assert!(screen.update(tap).is_empty());
    }

    #[test]
    fn an_unautomation_thread_and_a_non_shell_prompt_ask_for_no_offer() {
        // A chat no automation made.
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log"}));
        let effects = open(&mut screen, page(vec![(t, vec![ask])], None, 1));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::LoadAutomationOffer { .. }))
        );

        // An automation thread's edit prompt, and an answered shell prompt.
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 1, TurnStatus::Running, "post");
        let events = vec![
            requested(1, &t, "r1", "Edit", json!({"file_path": "/w/a.rs"})),
            requested(2, &t, "r2", "Bash", json!({"command": "git log"})),
            resolved(3, &t, "r2", json!({"behavior": "allow"}), "user"),
        ];
        let (_, effects) = automated(&chat, vec![(t, events)], 3);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::LoadAutomationOffer { .. }))
        );
    }

    #[test]
    fn a_follow_up_the_daemon_offers_nothing_on_keeps_three_answers() {
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 2, TurnStatus::Running, "and post it");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log --oneline"}));
        let (mut screen, _) = automated(&chat, vec![(t.clone(), vec![ask])], 1);
        // The user's own turn: the daemon says there is nothing to offer (Q7).
        screen.update(Event::AutomationOfferLoaded {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            offer: None,
        });
        let card = prompt_card(&screen);
        assert_eq!(card.automation, None);
        assert_eq!(card.answers.len(), 3);
        assert!(
            screen
                .update(Event::PermissionAnswerTapped {
                    turn_id: t.id,
                    request_id: "r1".to_owned(),
                    choice: PermissionChoice::AllowOnAutomation,
                    message: None,
                    scope: None,
                })
                .is_empty()
        );
    }

    #[test]
    fn allowed_on_every_run_reads_so_and_links_to_the_automation_editor() {
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 1, TurnStatus::Running, "post");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log --oneline"}));
        let (mut screen, _) = automated(&chat, vec![(t.clone(), vec![ask])], 1);
        started(&mut screen);
        automation_offered(&mut screen, &t, offer(automation));
        screen.update(Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AllowOnAutomation,
            message: None,
            scope: None,
        });
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: resolved(2, &t, "r1", json!({"behavior": "allow"}), "user"),
            },
        );
        let v = view(&screen);
        let TurnItemView::PermissionResolved {
            line,
            automation: granted,
            ..
        } = &v.turns[0].items[0]
        else {
            panic!("a resolved request: {:?}", v.turns[0].items);
        };
        assert_eq!(line, "Allowed git log * on every run of Daily poster");
        let granted = granted.as_ref().expect("the automation link");
        assert_eq!(
            (
                granted.automation_id.as_str(),
                granted.entry.as_str(),
                granted.link_label.as_str()
            ),
            (
                automation.to_string().as_str(),
                "git log *",
                "Edit automation"
            )
        );
    }

    #[test]
    fn a_refused_grant_reads_the_offer_again_and_keeps_the_card() {
        let automation = ot_client::domain::AutomationId::new_v7();
        let chat = automation_chat(automation);
        let t = turn(chat.id, 1, TurnStatus::Running, "post");
        let ask = requested(1, &t, "r1", "Bash", json!({"command": "git log --oneline"}));
        let (mut screen, _) = automated(&chat, vec![(t.clone(), vec![ask])], 1);
        automation_offered(&mut screen, &t, offer(automation));
        screen.update(Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AllowOnAutomation,
            message: None,
            scope: None,
        });
        let effects = screen.update(Event::PermissionAnswerFailed {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            message: Some("This automation already allows 20 commands.".to_owned()),
        });
        assert!(
            effects.iter().any(
                |e| matches!(e, Effect::LoadAutomationOffer { request_id, .. } if request_id == "r1")
            ),
            "{effects:?}"
        );
        assert!(
            prompt_of(&view(&screen).turns[0].items[0]).3,
            "answerable again"
        );
    }

    #[test]
    fn a_picked_scope_is_the_rule_the_answer_carries() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![requested(
            1,
            &t,
            "r1",
            "Bash",
            json!({"command": "pnpm run social:x-post --dry"}),
        )];
        open(&mut screen, page(vec![(t.clone(), events)], None, 1));
        let tap = |scope| Event::PermissionAnswerTapped {
            turn_id: t.id,
            request_id: "r1".to_owned(),
            choice: PermissionChoice::AlwaysAllow,
            message: None,
            scope,
        };
        let effects = screen.update(tap(Some(1)));
        let [
            Effect::RespondPermission {
                rule: Some(rule), ..
            },
        ] = effects.as_slice()
        else {
            panic!("an answer with a rule: {effects:?}");
        };
        assert_eq!(
            (rule.kind, rule.value.as_str()),
            (
                ot_client::domain::RuleKind::Prefix,
                "pnpm run social:x-post"
            )
        );
    }

    #[test]
    fn a_request_a_rule_allowed_reads_allowed_by_rule() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            requested(1, &t, "r1", "Bash", json!({"command": "cargo test"})),
            resolved(2, &t, "r1", json!({"behavior": "allow"}), "rule"),
        ];
        open(&mut screen, page(vec![(t, events)], None, 2));
        let v = view(&screen);
        let TurnItemView::PermissionResolved { outcome, line, .. } = &v.turns[0].items[0] else {
            panic!("a resolved request: {:?}", v.turns[0].items);
        };
        assert_eq!(*outcome, PermissionOutcome::AllowedByRule);
        assert!(line.starts_with("Allowed by rule: cargo test"), "{line}");
    }

    #[test]
    fn wake_on_pr_saves_and_a_failed_save_puts_the_switch_back_and_says_why() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        assert_eq!(screen.wake_on_pr(), None, "nothing to show until read");
        screen.update(Event::WakeOnPrLoaded {
            chat_id: chat.id,
            on: true,
        });
        let on = |screen: &ConversationScreen| screen.wake_on_pr().map(|w| (w.on, w.can_toggle));
        assert_eq!(on(&screen), Some((true, true)));

        assert_eq!(
            screen.update(Event::WakeOnPrToggled { on: false }),
            [Effect::SetWakeOnPr {
                chat_id: chat.id,
                on: false
            }]
        );
        assert_eq!(on(&screen), Some((false, false)));
        // A read that was already out does not undo the choice.
        screen.update(Event::WakeOnPrLoaded {
            chat_id: chat.id,
            on: true,
        });
        assert_eq!(on(&screen), Some((false, false)));

        let effects = screen.update(Event::WakeOnPrSaveFailed {
            chat_id: chat.id,
            on: false,
            message: Some("no such chat".to_owned()),
        });
        assert_eq!(
            effects,
            [Effect::Toast(Toast::error(
                "Could not change Wake on PR activity",
                "no such chat".to_owned(),
            ))]
        );
        assert_eq!(on(&screen), Some((true, true)));

        screen.set_online(false);
        assert_eq!(screen.update(Event::WakeOnPrToggled { on: false }), []);
        let offline = screen.wake_on_pr().expect("still shown");
        assert_eq!((offline.on, offline.can_toggle), (true, false));
        assert_eq!(offline.disabled_reason.as_deref(), Some(OFFLINE_REASON));
    }

    #[test]
    fn the_properties_column_lists_the_rules_and_revoking_one_sends_its_effect() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        open(&mut screen, page(Vec::new(), None, 0));
        started(&mut screen);
        let rule = |command: &str| ot_client::domain::ChatRule {
            id: ot_client::domain::ChatRuleId::new_v7(),
            chat_id: chat.id,
            spec: ot_client::domain::RuleSpec::for_request(
                "Bash",
                &json!({ "command": command }),
                None,
            )
            .expect("a rule"),
            created_at: UnixMillis(1),
        };
        let (check, nextest) = (rule("cargo check"), rule("cargo nextest run"));
        let mut loaded = session_of(&chat);
        loaded.allowed = vec![check.clone(), nextest];
        stream(
            &mut screen,
            ChatStreamEvent::SessionChanged { session: loaded },
        );
        let listed: Vec<String> = screen
            .session()
            .map(|s| {
                s.allowed
                    .iter()
                    .map(ot_client::domain::ChatRule::subject)
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(listed, ["cargo check", "cargo nextest"]);

        assert_eq!(
            screen.update(Event::RevokeRuleTapped { rule_id: check.id }),
            [Effect::RevokeChatRule {
                chat_id: chat.id,
                rule_id: check.id
            }]
        );
        // A rule the thread does not have sends nothing: no thread reaches another's rules.
        let other = ot_client::domain::ChatRuleId::new_v7();
        assert!(
            screen
                .update(Event::RevokeRuleTapped { rule_id: other })
                .is_empty()
        );
    }

    #[test]
    fn a_question_card_numbers_its_options_across_questions_and_shows_the_wait() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 11_000);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        open(
            &mut screen,
            page(vec![(t.clone(), vec![asked(1, &t, "q1")])], None, 1),
        );
        started(&mut screen);
        let v = view(&screen);
        let TurnItemView::QuestionPrompt {
            questions, card, ..
        } = &v.turns[0].items[0]
        else {
            panic!("question");
        };
        let keys: Vec<Option<&str>> = questions
            .iter()
            .flat_map(|q| q.options.iter().map(|o| o.key_hint.as_deref()))
            .collect();
        let expected: Vec<Option<String>> = (1..=keys.len()).map(|n| Some(n.to_string())).collect();
        assert_eq!(
            keys.iter()
                .map(|k| k.map(str::to_owned))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(card.waiting_label, "Waiting 10 seconds");
        assert_eq!(card.title, "The agent asks");
    }

    #[test]
    fn the_composer_queues_for_after_while_a_request_waits_and_the_wait_ticks() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 131_000);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![requested(2, &t, "r1", "Bash", json!({"command": "ls"}))];
        open(&mut screen, page(vec![(t.clone(), events)], None, 2));
        started(&mut screen);
        let composer = ComposerView {
            send_label: "Queue".to_owned(),
            ..ComposerView::default()
        };
        let waiting = screen.view(None, composer.clone());
        assert_eq!(waiting.composer.send_label, "Queue for after");
        assert!(waiting.composer.will_queue);
        assert!(waiting.composer.placeholder.contains("request"));
        // The wait moves, so the screen asks for a refresh each second.
        let generation = screen.stream_generation;
        assert!(matches!(
            screen.update(Event::Ticked { generation }).as_slice(),
            [Effect::TickChat { .. }]
        ));
        // Once answered, it is just a running turn again.
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: resolved(3, &t, "r1", json!({"behavior": "allow"}), "user"),
            },
        );
        let after = screen.view(None, composer);
        assert_eq!(after.composer.send_label, "Queue");
    }

    fn with_clock(screen: ConversationScreen, now_ms: i64) -> ConversationScreen {
        screen.with_drawer_context(Clock::fixed(now_ms), Some("/Users/matt".to_owned()))
    }

    #[test]
    fn the_recordings_the_retention_setting_removed_reach_the_view() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 131_000);
        open(&mut screen, page(Vec::new(), None, 4));
        let path = "/data/chats/c/recordings/recording-20261101-090000.gif".to_owned();
        for (chat_id, paths) in [
            (chat.id, vec![path.clone()]),
            // Another chat's answer never lands here.
            (ChatId::new_v7(), Vec::new()),
        ] {
            screen.update(Event::RemovedCapturesLoaded { chat_id, paths });
        }
        assert_eq!(view(&screen).removed_captures, [path]);
    }

    #[test]
    fn linked_issues_link_on_paste_show_as_chips_and_unlink() {
        let mut with_target = chat("c", 1, false);
        with_target.targets = vec![ot_client::domain::CheckoutId::new_v7()];
        let item = ChatListItem {
            detail: Default::default(),
            chat: with_target.clone(),
            running: false,
            attention: ot_client::domain::ChatAttention::default(),
        };
        let mut screen = ConversationScreen::new(Some(with_target.id), Some(&item));
        screen.set_online(true);
        open(&mut screen, page(Vec::new(), None, 4));
        assert_eq!(
            screen.update(Event::LinkIssue {
                reference: "https://github.com/o/r/issues/42".to_owned()
            }),
            [Effect::LinkChatIssue {
                chat_id: with_target.id,
                reference: "https://github.com/o/r/issues/42".to_owned()
            }]
        );
        let repository_id = RepositoryId::new_v7();
        let link = ChatIssueLink {
            repository_id,
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            url: "https://github.com/o/r/issues/42".to_owned(),
            tracker: ot_client::domain::IssueTrackerKind::GitHub,
            linked_at: ot_client::domain::UnixMillis(1),
            sent: false,
        };
        screen.update(Event::IssueLinksLoaded {
            chat_id: with_target.id,
            links: vec![link.clone()],
        });
        // Another chat's links never land here.
        screen.update(Event::IssueLinksLoaded {
            chat_id: ChatId::new_v7(),
            links: Vec::new(),
        });
        let chips = view(&screen).linked_issues;
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].display_key, "#42");
        assert_eq!(chips[0].remove_label, "Unlink #42");
        assert_eq!(chips[0].repository_id, repository_id.to_string());
        assert_eq!(
            screen.update(Event::ChatChanged {
                chat_id: with_target.id
            }),
            [
                Effect::LoadChatIssueLinks {
                    chat_id: with_target.id
                },
                Effect::LoadRemovedCaptures {
                    chat_id: with_target.id
                }
            ]
        );
        assert_eq!(
            screen.update(Event::UnlinkIssueTapped {
                repository_id,
                key: "42".to_owned()
            }),
            [Effect::UnlinkChatIssue {
                chat_id: with_target.id,
                repository_id,
                key: "42".to_owned()
            }]
        );

        // A chat with no working folder has no repository to read issues from.
        let bare = chat("b", 1, false);
        let mut screen = online(&bare);
        assert!(!screen.can_link_issues());
        assert_eq!(
            screen.update(Event::LinkIssue {
                reference: "42".to_owned()
            }),
            []
        );
    }

    #[test]
    fn the_session_is_read_once_the_stream_is_accepted_and_every_resubscribe() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 131_000);
        open(&mut screen, page(Vec::new(), None, 4));
        assert!(view(&screen).drawer.is_none(), "nothing before the stream");
        let generation = screen.stream_generation;
        assert_eq!(
            screen.update(Event::StreamStarted { generation }),
            [
                Effect::LoadChatSession {
                    chat_id: chat.id,
                    generation
                },
                Effect::LoadChildren {
                    chat_id: chat.id,
                    generation
                },
                Effect::LoadChatIssueLinks { chat_id: chat.id },
                Effect::LoadRemovedCaptures { chat_id: chat.id },
                Effect::LoadWakeOnPr { chat_id: chat.id }
            ]
        );
        // A stale stream's start asks for nothing.
        assert_eq!(screen.update(Event::StreamStarted { generation: 0 }), []);
        screen.update(Event::SessionLoaded {
            generation,
            session: session_of(&chat),
        });
        let drawer = view(&screen).drawer.expect("drawer");
        assert_eq!(drawer.session.map(|s| s.model).as_deref(), Some("Opus"));
        assert_eq!(
            drawer
                .environment
                .map(|rows| rows[0].path.clone())
                .as_deref(),
            Some("~/Development/apex")
        );
        // A resubscribe (the stream ended) reads it again.
        screen.update(Event::StreamEnded { generation });
        let generation = screen.stream_generation;
        assert_eq!(
            screen.update(Event::StreamStarted { generation }),
            [
                Effect::LoadChatSession {
                    chat_id: chat.id,
                    generation
                },
                Effect::LoadChildren {
                    chat_id: chat.id,
                    generation
                },
                Effect::LoadChatIssueLinks { chat_id: chat.id },
                Effect::LoadRemovedCaptures { chat_id: chat.id },
                Effect::LoadWakeOnPr { chat_id: chat.id }
            ]
        );
    }

    #[test]
    fn session_changed_replaces_the_drawer_and_beats_an_older_answer() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 131_000);
        open(&mut screen, page(Vec::new(), None, 4));
        started(&mut screen);
        let mut changed = session_of(&chat);
        changed.cost.total_usd = Some(1.5);
        changed.activity.in_flight.clear();
        stream(
            &mut screen,
            ChatStreamEvent::SessionChanged {
                session: changed.clone(),
            },
        );
        let total = |screen: &ConversationScreen| {
            view(screen)
                .drawer
                .and_then(|d| d.cost)
                .and_then(|c| c.total)
        };
        assert_eq!(total(&screen).as_deref(), Some("$1.50"));
        // The `chat.session` answer was read before that change: it must not win.
        let generation = screen.stream_generation;
        screen.update(Event::SessionLoaded {
            generation,
            session: session_of(&chat),
        });
        assert_eq!(total(&screen).as_deref(), Some("$1.50"));
        // A later change replaces it again; one for another chat is ignored.
        changed.cost.total_usd = Some(2.0);
        stream(
            &mut screen,
            ChatStreamEvent::SessionChanged {
                session: changed.clone(),
            },
        );
        assert_eq!(total(&screen).as_deref(), Some("$2.00"));
        changed.chat_id = ChatId::new_v7();
        changed.cost.total_usd = Some(9.0);
        stream(
            &mut screen,
            ChatStreamEvent::SessionChanged { session: changed },
        );
        assert_eq!(total(&screen).as_deref(), Some("$2.00"));
    }

    #[test]
    fn running_times_tick_while_a_tool_call_is_in_flight_and_follow_the_clock() {
        let chat = chat("c", 1, false);
        let now = Arc::new(AtomicI64::new(131_000));
        let clock = Clock::from_fn({
            let now = Arc::clone(&now);
            move || now.load(Ordering::SeqCst)
        });
        let mut screen = online(&chat).with_drawer_context(clock, None);
        open(&mut screen, page(Vec::new(), None, 4));
        let generation = screen.stream_generation;
        screen.update(Event::StreamStarted { generation });
        let effects = screen.update(Event::SessionLoaded {
            generation,
            session: session_of(&chat),
        });
        assert_eq!(
            effects,
            [Effect::TickChat {
                generation,
                delay: DRAWER_TICK
            }]
        );
        let elapsed = |screen: &ConversationScreen| {
            view(screen)
                .drawer
                .and_then(|d| d.activity)
                .map(|a| a.in_flight[0].elapsed_label.clone())
        };
        assert_eq!(elapsed(&screen).as_deref(), Some("2m 10s"));
        now.store(132_000, Ordering::SeqCst);
        // The timer ran out: the next one is asked for, and the label moved.
        assert_eq!(
            screen.update(Event::Ticked { generation }),
            [Effect::TickChat {
                generation,
                delay: DRAWER_TICK
            }]
        );
        assert_eq!(elapsed(&screen).as_deref(), Some("2m 11s"));
        // Nothing in flight: the timer stops.
        let mut idle = session_of(&chat);
        idle.activity.in_flight.clear();
        stream(
            &mut screen,
            ChatStreamEvent::SessionChanged { session: idle },
        );
        assert_eq!(screen.update(Event::Ticked { generation }), []);
    }

    #[test]
    fn offline_the_conversation_keeps_its_drawer() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 131_000);
        open(&mut screen, page(Vec::new(), None, 4));
        started(&mut screen);
        let generation = screen.stream_generation;
        screen.update(Event::SessionLoaded {
            generation,
            session: session_of(&chat),
        });
        let before = view(&screen).drawer;
        assert!(before.is_some());
        screen.set_online(false);
        let v = view(&screen);
        assert!(v.stale);
        assert_eq!(v.drawer, before);
        // No timer runs offline.
        assert_eq!(screen.update(Event::Ticked { generation }), []);
    }

    fn warning(
        id: i64,
        turn: &ChatTurn,
        message: &str,
        repository: Option<RepositoryId>,
    ) -> ChatEvent {
        event(
            id,
            turn,
            "warning",
            match repository {
                Some(repository) => json!({
                    "kind": "warning",
                    "message": message,
                    "unapprovedCreate": repository.to_string(),
                }),
                None => json!({"kind": "warning", "message": message}),
            },
        )
    }

    #[test]
    fn an_unapproved_create_command_is_a_prompt_from_the_structured_signal_not_the_text() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let (apex, web) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        open(
            &mut screen,
            page(
                vec![(
                    t.clone(),
                    vec![
                        // The same words, with no repository: nothing to approve.
                        warning(1, &t, "The create command is not approved", None),
                        warning(
                            2,
                            &t,
                            "apex has a create command that is not approved",
                            Some(apex),
                        ),
                        warning(
                            3,
                            &t,
                            "web has a create command that is not approved",
                            Some(web),
                        ),
                    ],
                )],
                None,
                3,
            ),
        );
        let prompts = view(&screen).worktree_prompts;
        assert_eq!(
            prompts
                .iter()
                .map(|p| p.repository_id.clone())
                .collect::<Vec<_>>(),
            [apex.to_string(), web.to_string()]
        );
        assert_eq!(prompts[0].action_label, "Review and approve");
        assert_eq!(prompts[0].dismiss_label, "Not now");
        assert_eq!(
            prompts[0].message,
            "apex has a create command that is not approved"
        );
        // "Not now" hides one; approving the other settles it; revoking brings it back.
        screen.update(Event::DismissWorktreePrompt {
            repository_id: apex,
        });
        screen.update(Event::WorktreeApprovalChanged {
            repository_id: web,
            approved: true,
        });
        assert!(view(&screen).worktree_prompts.is_empty());
        screen.update(Event::WorktreeApprovalChanged {
            repository_id: web,
            approved: false,
        });
        assert_eq!(view(&screen).worktree_prompts.len(), 1);
    }

    fn skipped_event(id: i64, turn: &ChatTurn, servers: &[(&str, &str)]) -> ChatEvent {
        let servers: Vec<Value> = servers
            .iter()
            .map(|(name, var)| json!({"name": name, "reason": {"kind": "missingEnv", "var": var}}))
            .collect();
        event(
            id,
            turn,
            "mcpSkipped",
            json!({"kind": "mcpSkipped", "servers": servers}),
        )
    }

    #[test]
    fn skipped_servers_are_one_collapsed_notice_shown_again_only_when_the_set_changes() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let first = turn(chat.id, 1, TurnStatus::Completed, "one");
        let same = turn(chat.id, 2, TurnStatus::Completed, "two");
        let changed = turn(chat.id, 3, TurnStatus::Completed, "three");
        let five = [
            ("github", "GITHUB_TOKEN"),
            ("github-2", "GITHUB_TOKEN"),
            ("github-3", "GITHUB_TOKEN"),
            ("maestro", "MAESTRO"),
            ("maestro-2", "MAESTRO"),
        ];
        open(
            &mut screen,
            page(
                vec![
                    (first.clone(), vec![skipped_event(1, &first, &five)]),
                    (same.clone(), vec![skipped_event(2, &same, &five)]),
                    (
                        changed.clone(),
                        vec![skipped_event(3, &changed, &[("github", "GITHUB_TOKEN")])],
                    ),
                ],
                None,
                3,
            ),
        );
        let v = view(&screen);
        let notice = |i: usize| {
            v.turns[i]
                .items
                .iter()
                .find(|item| {
                    matches!(
                        item,
                        TurnItemView::McpSkipped { .. } | TurnItemView::Warning { .. }
                    )
                })
                .cloned()
        };
        let Some(TurnItemView::McpSkipped { summary, lines }) = notice(0) else {
            panic!("the first turn shows the notice");
        };
        assert_eq!(summary, "5 MCP servers were left out of this run");
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0].text,
            "MCP servers `github`, `github-2`, `github-3` were left out of this run: \
             `GITHUB_TOKEN` is not set in the daemon's environment."
        );
        assert_eq!(lines[1].servers.len(), 2);
        assert_eq!(notice(1), None, "the same set shows nothing new");
        // One server keeps today's sentence.
        assert_eq!(
            notice(2),
            Some(TurnItemView::Warning {
                message: "MCP server `github` was left out of this run: `GITHUB_TOKEN` is not \
                          set in the daemon's environment."
                    .to_owned()
            })
        );
    }

    #[test]
    fn a_rewind_marker_is_its_own_row_and_the_other_turns_can_be_rewound_while_idle() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let first = turn(chat.id, 1, TurnStatus::Completed, "first");
        let mut marker = turn(
            chat.id,
            2,
            TurnStatus::Completed,
            "Rewound to before turn 1",
        );
        marker.kind = ChatTurnKind::RewindMarker;
        marker.job_id = None;
        open(
            &mut screen,
            page(
                vec![(first.clone(), vec![]), (marker.clone(), vec![])],
                None,
                0,
            ),
        );
        let turns = view(&screen).turns;
        assert!(!turns[0].is_rewind_marker && turns[0].can_rewind);
        assert_eq!(turns[0].rewind_label, "Rewind to here");
        assert_eq!(
            turns[0].rewind_hint,
            "Rewind the thread to before this message"
        );
        assert_eq!(turns[0].copy_label, "Copy");
        assert!(turns[1].is_rewind_marker);
        assert_eq!(turns[1].prompt, "Rewound to before turn 1");
        assert!(turns[1].items.is_empty());
        assert_eq!(turns[1].rewind_label, "Undo this rewind");
        // While a turn runs, no turn can be rewound.
        let running = turn(chat.id, 3, TurnStatus::Running, "busy");
        screen.update(Event::TurnChanged { turn: running });
        let turns = view(&screen).turns;
        assert!(turns.iter().all(|t| !t.can_rewind));
        assert_eq!(
            turns[0].rewind_disabled_reason.as_deref(),
            Some("Wait for the running turn to finish, or stop it")
        );
    }

    #[test]
    fn the_changes_are_read_when_a_turn_ends_and_after_a_rewind_and_an_answer_for_another_chat_is_dropped()
     {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let running = turn(chat.id, 1, TurnStatus::Running, "go");
        open(&mut screen, page(vec![(running.clone(), vec![])], None, 0));
        let mut done = running.clone();
        done.status = TurnStatus::Completed;
        let effects = screen.update(Event::TurnChanged { turn: done });
        assert!(
            effects.iter().any(
                |e| matches!(e, Effect::LoadChatChanges { chat_id, .. } if *chat_id == chat.id)
            ),
            "{effects:?}"
        );
        // Nothing ended: nothing is read.
        assert!(
            !screen
                .update(Event::StopTapped)
                .iter()
                .any(|e| matches!(e, Effect::LoadChatChanges { .. }))
        );
        // An answer for another chat does not reach this one.
        let changes_before = view(&screen).changes;
        screen.update(Event::Changes {
            chat_id: Some(ChatId::new_v7()),
            event: chat_changes::Event::Loaded {
                generation: 99,
                outcome: Ok(ot_client::ChatChanges::default()),
            },
        });
        assert_eq!(view(&screen).changes, changes_before);
    }

    #[test]
    fn a_message_footer_says_when_it_was_sent_in_the_local_zone() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.clock = Clock::fixed(2_000);
        let first = turn(chat.id, 1, TurnStatus::Completed, "first");
        open(&mut screen, page(vec![(first, vec![])], None, 0));
        assert_eq!(view(&screen).turns[0].time_label, "12:00 AM");
        screen.set_utc_offset(-5 * 3600);
        assert_eq!(view(&screen).turns[0].time_label, "7:00 PM");
        // Another day names the day.
        screen.clock = Clock::fixed(2 * 86_400_000);
        assert_eq!(view(&screen).turns[0].time_label, "Dec 31, 7:00 PM");
    }

    #[test]
    fn the_rewind_dialog_counts_the_turns_and_queued_messages_after_its_message() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.clock = Clock::fixed(2_000);
        let first = turn(chat.id, 1, TurnStatus::Completed, "first");
        let second = turn(chat.id, 2, TurnStatus::Completed, "second");
        let third = turn(chat.id, 3, TurnStatus::Completed, "third");
        let mut marker = turn(chat.id, 4, TurnStatus::Completed, "Rewound");
        marker.kind = ChatTurnKind::RewindMarker;
        marker.job_id = None;
        let mut waiting = turn(chat.id, 5, TurnStatus::Queued, "later");
        waiting.job_id = None;
        open(
            &mut screen,
            page(
                vec![
                    (first, vec![]),
                    (second.clone(), vec![]),
                    (third, vec![]),
                    (marker, vec![]),
                    (waiting, vec![]),
                ],
                None,
                0,
            ),
        );
        screen.update(Event::Rewind {
            chat_id: None,
            event: rewind::Event::Input(rewind::RewindInput::Start {
                turn_id: second.id.to_string(),
            }),
        });
        let dialog = view(&screen).rewind.expect("rewind");
        assert_eq!(dialog.title, "Rewind to 12:00 AM");
        assert_eq!(dialog.intro, "Back to just before “second”");
        assert_eq!(dialog.undo[0].name, "Conversation");
        assert_eq!(dialog.undo[0].summary, "2 turns, 1 queued message");
    }

    #[test]
    fn rewinding_reads_the_thread_and_its_changes_again() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        open(&mut screen, page(vec![(t.clone(), vec![])], None, 0));
        let effects = screen.update(Event::Rewind {
            chat_id: None,
            event: rewind::Event::Input(rewind::RewindInput::Start {
                turn_id: t.id.to_string(),
            }),
        });
        assert_eq!(
            effects,
            [Effect::PreviewRewind {
                chat_id: chat.id,
                turn_id: t.id
            }]
        );
        screen.update(Event::Rewind {
            chat_id: Some(chat.id),
            event: rewind::Event::Previewed {
                turn_id: t.id,
                outcome: Ok(ot_client::RewindPreview {
                    turn_id: t.id,
                    repos: vec![],
                    blocked: None,
                    note: None,
                }),
            },
        });
        // Nothing to restore: confirm is disabled.
        let rewind_view = view(&screen).rewind.expect("rewind");
        assert!(!rewind_view.can_confirm);
        assert_eq!(
            rewind_view.confirm_disabled_reason.as_deref(),
            Some("This turn has nothing to restore")
        );
    }

    fn failing_result(id: i64, turn: &ChatTurn, call: &str, output: &str) -> ChatEvent {
        event(
            id,
            turn,
            "toolResult",
            json!({"kind": "toolResult", "id": call, "output": output, "isError": true}),
        )
    }

    fn activity(item: &TurnItemView) -> &ActivityGroupView {
        match item {
            TurnItemView::Activity { group } => group,
            other => panic!("expected an activity group, got {other:?}"),
        }
    }

    /// A turn of: think, read, [text], run (fails), edit, run (passes), [permission], search.
    fn working_turn() -> (ConversationScreen, ChatTurn) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            event(
                1,
                &t,
                "thinking",
                json!({"kind": "thinking", "text": "look around"}),
            ),
            tool_call(2, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(3, &t, "r", "x"),
            text(4, &t, "Found it."),
            tool_call(5, &t, "b1", "Bash", json!({"command": "cargo test"})),
            failing_result(6, &t, "b1", "1 failed"),
            tool_call(
                7,
                &t,
                "e",
                "Edit",
                json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"}),
            ),
            tool_result(8, &t, "e", "ok"),
            tool_call(9, &t, "b2", "Bash", json!({"command": "cargo test"})),
            tool_result(10, &t, "b2", "ok"),
            requested(11, &t, "p1", "Write", json!({"file_path": "z"})),
            resolved(12, &t, "p1", json!({"behavior": "allow"}), "user"),
            tool_call(13, &t, "g", "Grep", json!({"pattern": "needle"})),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 13));
        started(&mut screen);
        (screen, t)
    }

    #[test]
    fn a_turn_folds_every_step_into_one_line_where_the_first_happened() {
        let (mut screen, _) = working_turn();
        let items = opened_view(&mut screen).turns[0].items.clone();
        // The text and the permission record keep their places; every step is on the one line.
        assert_eq!(items.len(), 3, "{items:?}");
        let line = activity(&items[0]);
        assert!(matches!(items[1], TurnItemView::Text { .. }));
        assert!(matches!(items[2], TurnItemView::PermissionResolved { .. }));
        assert_eq!(line.verb, "Working");
        assert_eq!(line.step_count, 6);
        assert_eq!(line.steps.len(), 6);
        assert_eq!(
            line.counts
                .iter()
                .map(|c| (c.kind, c.count))
                .collect::<Vec<_>>(),
            [
                (ActivityKind::Thought, 1),
                (ActivityKind::Read, 1),
                (ActivityKind::Search, 1),
                (ActivityKind::Edit, 1),
                (ActivityKind::Command, 2),
            ]
        );
        assert!(line.running);
        assert_eq!(line.state, ActivityState::Running);
        assert!(line.line.starts_with("6 steps so far"), "{}", line.line);
        // The grep in flight is the status strip's live line.
        assert_eq!(line.live.as_ref().map(|l| l.step_number), Some(6));
        assert_eq!(line.steps[5].kind, ActivityKind::Search);
    }

    #[test]
    fn a_finished_turn_shows_exactly_one_line() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let events = vec![
            tool_call(1, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(2, &t, "r", "x"),
            text(3, &t, "First."),
            tool_call(4, &t, "b", "Bash", json!({"command": "cargo test"})),
            failing_result(5, &t, "b", "boom"),
            text(6, &t, "Second."),
            tool_call(
                7,
                &t,
                "e",
                "Edit",
                json!({"file_path": "a.rs", "new_string": "q"}),
            ),
            tool_result(8, &t, "e", "ok"),
            text(9, &t, "Done."),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 9));
        started(&mut screen);
        let items = view(&screen).turns[0].items.clone();
        let lines: Vec<_> = items
            .iter()
            .filter(|i| matches!(i, TurnItemView::Activity { .. }))
            .collect();
        assert_eq!(lines.len(), 1, "{items:?}");
        let line = activity(&items[0]);
        assert!(!line.running && line.live.is_none());
        assert_eq!(line.state, ActivityState::Failed);
        assert_eq!(line.step_count, 3);
        // The failure is on the folded line.
        assert_eq!(
            line.failure.as_ref().map(|f| f.badge.as_str()),
            Some("1 failed")
        );
        assert_eq!(line.tone, Tone::Danger);
    }

    #[test]
    fn a_failed_step_shows_on_the_closed_summary_with_the_later_fix() {
        let (mut screen, _) = working_turn();
        let items = view(&screen).turns[0].items.clone();
        let group = activity(&items[0]);
        assert!(!group.open);
        assert!(group.steps.is_empty(), "a closed group sends no steps");
        let failure = group.failure.as_ref().expect("failure");
        assert_eq!((failure.failed, failure.fixed), (1, 1));
        assert!(
            group.summary.contains("1 step failed, then fixed"),
            "{}",
            group.summary
        );
        let items = opened_view(&mut screen).turns[0].items.clone();
        let group = activity(&items[0]);
        assert_eq!(group.steps[2].result_note.as_deref(), Some("1 failed"));
        assert_eq!(group.steps[3].result_note.as_deref(), Some("+1 -1"));
        assert_eq!(group.steps[4].result_note.as_deref(), Some("passed"));
    }

    #[test]
    fn a_turn_waiting_on_a_permission_says_so_on_its_line() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            tool_call(1, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(2, &t, "r", "x"),
            requested(3, &t, "p1", "Write", json!({"file_path": "z"})),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 3));
        started(&mut screen);
        let items = view(&screen).turns[0].items.clone();
        let line = activity(&items[0]);
        assert_eq!(line.state, ActivityState::Waiting);
        assert_eq!(line.waiting_label.as_deref(), Some("Needs approval"));
        assert!(line.live.is_none());
    }

    #[test]
    fn toggle_intents_open_the_line_one_step_and_pick_a_filter() {
        let (mut screen, _) = working_turn();
        let line_of =
            |screen: &ConversationScreen| activity(&view(screen).turns[0].items[0]).clone();
        let id = line_of(&screen).id;
        assert!(!line_of(&screen).open);
        screen.update(Event::ToggleActivityGroup {
            group_id: id.clone(),
        });
        let line = line_of(&screen);
        assert!(line.open);
        // Six steps: the filter row shows, with Failed since a step failed.
        let labels: Vec<_> = line.filters.iter().map(|f| f.label.clone()).collect();
        assert_eq!(labels, ["All", "Edits", "Commands", "Failed"]);
        screen.update(Event::ToggleActivityStep {
            group_id: id.clone(),
            step_id: "e".to_owned(),
        });
        let open: Vec<bool> = line_of(&screen).steps.iter().map(|s| s.open).collect();
        assert_eq!(open, [false, false, false, true, false, false]);
        // Opening another step closes the first.
        screen.update(Event::ToggleActivityStep {
            group_id: id.clone(),
            step_id: "r".to_owned(),
        });
        let open: Vec<bool> = line_of(&screen).steps.iter().map(|s| s.open).collect();
        assert_eq!(open, [false, true, false, false, false, false]);
        screen.update(Event::SetActivityFilter {
            group_id: id.clone(),
            filter: ActivityFilter::Commands,
        });
        let ids: Vec<_> = line_of(&screen)
            .steps
            .iter()
            .map(|s| s.id.clone())
            .collect();
        assert_eq!(ids, ["b1", "b2"]);
        screen.update(Event::SetActivityFilter {
            group_id: id.clone(),
            filter: ActivityFilter::All,
        });
        assert_eq!(line_of(&screen).steps.len(), 6);
        screen.update(Event::ToggleAllActivityGroups);
        assert!(!line_of(&screen).open);
        screen.update(Event::ToggleAllActivityGroups);
        assert!(line_of(&screen).open);
    }

    #[test]
    fn the_failure_badge_opens_the_line_on_its_first_failed_step() {
        let (mut screen, _) = working_turn();
        let id = activity(&view(&screen).turns[0].items[0]).id.clone();
        screen.update(Event::ShowActivityFailures {
            group_id: id.clone(),
        });
        let line = activity(&view(&screen).turns[0].items[0]).clone();
        assert!(line.open);
        assert!(
            line.filters
                .iter()
                .any(|f| f.selected && f.filter == ActivityFilter::Failed)
        );
        assert_eq!(line.steps.len(), 1);
        assert_eq!(line.steps[0].id, "b1");
        assert!(line.steps[0].open);
    }

    #[test]
    fn a_running_group_keeps_its_id_and_the_users_toggles_while_it_streams() {
        let (mut screen, t) = working_turn();
        let id = activity(&view(&screen).turns[0].items[0]).id.clone();
        screen.update(Event::ToggleActivityGroup {
            group_id: id.clone(),
        });
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: tool_result(14, &t, "g", "a\nb"),
            },
        );
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: tool_call(15, &t, "r2", "Read", json!({"file_path": "b.rs"})),
            },
        );
        let items = view(&screen).turns[0].items.clone();
        let group = activity(&items[0]);
        assert_eq!(group.id, id);
        assert!(group.open && group.running);
        assert_eq!(group.steps.len(), 7);
        assert_eq!(group.steps[5].result_note.as_deref(), Some("2 hits"));
        let live = group.live.as_ref().expect("live");
        assert_eq!((live.step_number, live.step_count), (7, 7));
        assert!(live.line.starts_with("Reading b.rs"), "{}", live.line);
        // Reply text below the line: the line stays where it is, open, and nothing is in flight.
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: text(16, &t, "Done."),
            },
        );
        let items = view(&screen).turns[0].items.clone();
        let group = activity(&items[0]);
        assert_eq!(group.id, id);
        assert!(group.open && group.running && group.live.is_none());
        assert!(matches!(items.last(), Some(TurnItemView::Text { .. })));
    }

    #[test]
    fn a_running_turn_ticks_while_its_group_runs() {
        let (mut screen, _) = working_turn();
        let generation = screen.stream_generation;
        let effects = screen.update(Event::Ticked { generation });
        assert!(
            matches!(effects.as_slice(), [Effect::TickChat { .. }]),
            "{effects:?}"
        );
    }

    #[test]
    fn resolved_questions_and_permissions_have_a_one_line_summary_and_open_to_the_card() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![
            asked(1, &t, "q1"),
            answered(2, &t, "q1", json!({COLOR: "blue"}), "user"),
            requested(3, &t, "p1", "Bash", json!({"command": "cargo test"})),
            resolved(4, &t, "p1", json!({"behavior": "allow"}), "user"),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 4));
        let items = view(&screen).turns[0].items.clone();
        let TurnItemView::QuestionResolved { id, line, open, .. } = &items[0] else {
            panic!("expected a resolved question");
        };
        assert_eq!(line, &format!("{COLOR} blue"));
        assert!(!open);
        let TurnItemView::PermissionResolved {
            line: perm,
            id: perm_id,
            ..
        } = &items[1]
        else {
            panic!("expected a resolved permission");
        };
        assert!(perm.starts_with("Allowed once: cargo test"), "{perm}");
        screen.update(Event::ToggleResolvedCard {
            card_id: id.clone(),
        });
        screen.update(Event::ToggleResolvedCard {
            card_id: perm_id.clone(),
        });
        let items = view(&screen).turns[0].items.clone();
        assert!(matches!(
            &items[0],
            TurnItemView::QuestionResolved { open: true, .. }
        ));
        assert!(matches!(
            &items[1],
            TurnItemView::PermissionResolved { open: true, .. }
        ));
    }

    #[test]
    fn the_thread_status_follows_the_open_turn_its_prompts_and_the_latest_end() {
        let chat = chat("c", 1, false);
        let mut screen = with_clock(online(&chat), 300_000);
        assert_eq!(view(&screen).status, None, "nothing has run");

        let mut t = turn(chat.id, 1, TurnStatus::Running, "go");
        t.started_at = Some(UnixMillis(60_000));
        open(&mut screen, page(vec![(t.clone(), vec![])], Some(1), 2));
        let working = view(&screen).status.expect("working");
        assert_eq!(
            (working.label.as_str(), working.pill.as_str()),
            ("Working", "Working · 4m")
        );

        // A prompt waiting on the user wins, timed from when it was asked.
        let ask = requested(7, &t, "r1", "Bash", json!({"command": "ls"}));
        let asked_at = ask.at.0;
        stream(&mut screen, ChatStreamEvent::Event { event: ask });
        let waiting = view(&screen).status.expect("needs you");
        assert_eq!(waiting.label, "Needs you");
        assert_eq!(waiting.tone, Tone::Warning);
        assert_eq!(
            waiting.pill,
            format!(
                "Needs you · {}",
                crate::thread_chrome::short_duration(300_000 - asked_at)
            )
        );

        // Answered, it is working again; settled, it is Done.
        stream(
            &mut screen,
            ChatStreamEvent::Event {
                event: resolved(8, &t, "r1", json!({"behavior": "allow"}), "user"),
            },
        );
        assert_eq!(view(&screen).status.expect("status").label, "Working");
        let mut done = t.clone();
        done.status = TurnStatus::Completed;
        screen.update(Event::TurnChanged { turn: done });
        let status = view(&screen).status.expect("done");
        assert_eq!((status.pill.as_str(), status.tone), ("Done", Tone::Success));

        let mut failed = turn(chat.id, 2, TurnStatus::Failed, "again");
        failed.id = ChatTurnId::new_v7();
        screen.update(Event::TurnChanged { turn: failed });
        assert_eq!(view(&screen).status.expect("failed").label, "Failed");
    }

    use ActivityVisibility::{HideAll, HideSuccessful, ShowAll, Zen};

    /// A turn with a thought, a read that passed, text between, a command that failed, a visual, a
    /// delegated child's card, a refused tool, a warning, an answered permission and question,
    /// and a final reply.
    fn mixed_events(t: &ChatTurn) -> Vec<ChatEvent> {
        vec![
            event(
                1,
                t,
                "thinking",
                json!({"kind": "thinking", "text": "look"}),
            ),
            tool_call(2, t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(3, t, "r", "x"),
            text(4, t, "Now the tests."),
            tool_call(5, t, "b", "Bash", json!({"command": "cargo test"})),
            failing_result(6, t, "b", "1 failed"),
            tool_call(7, t, "v", "show_visual", json!({"html": "<p>x</p>"})),
            tool_result(8, t, "v", "Shown."),
            event(
                9,
                t,
                CHILD_STARTED_EVENT,
                json!({"childChatId": ChatId::new_v7(), "title": "Check", "driver": "claude",
                       "target": {"kind": "sameCheckout"}}),
            ),
            event(
                10,
                t,
                "permissionDenied",
                json!({"kind": "permissionDenied", "tool": "Bash", "message": "no"}),
            ),
            event(
                11,
                t,
                "warning",
                json!({"kind": "warning", "message": "careful"}),
            ),
            requested(12, t, "p", "Write", json!({"file_path": "z"})),
            resolved(13, t, "p", json!({"behavior": "allow"}), "user"),
            asked(14, t, "q"),
            event(
                15,
                t,
                "questionAnswered",
                json!({"kind": "questionAnswered", "requestId": "q", "by": "user",
                       "answers": {COLOR: "red"}}),
            ),
            text(16, t, "Done: one test fails."),
        ]
    }

    fn mixed(status: TurnStatus, visibility: ActivityVisibility) -> (ConversationScreen, ChatTurn) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_visibility(visibility);
        let t = turn(chat.id, 1, status, "go");
        let events = mixed_events(&t);
        open(&mut screen, page(vec![(t.clone(), events)], None, 16));
        started(&mut screen);
        (screen, t)
    }

    /// The turn's items by name, in order.
    fn shape(turn: &TurnView) -> Vec<&'static str> {
        turn.items
            .iter()
            .map(|item| match item {
                TurnItemView::Text { .. } => "text",
                TurnItemView::Activity { .. } => "activity",
                TurnItemView::Visual { .. } => "visual",
                TurnItemView::Child { .. } => "child",
                TurnItemView::PermissionDenied { .. } => "denied",
                TurnItemView::Warning { .. } => "warning",
                TurnItemView::PermissionResolved { .. } => "permission",
                TurnItemView::QuestionResolved { .. } => "question",
                TurnItemView::PermissionPrompt { .. } => "permissionPrompt",
                TurnItemView::QuestionPrompt { .. } => "questionPrompt",
                _ => "other",
            })
            .collect()
    }

    const ALWAYS: [&str; 4] = ["denied", "warning", "permission", "question"];

    fn hidden_label(turn: &TurnView) -> Option<&str> {
        turn.hidden.as_ref().map(|h| h.label.as_str())
    }

    #[test]
    fn show_all_hides_nothing() {
        let (screen, _) = mixed(TurnStatus::Completed, ShowAll);
        let turn = &view(&screen).turns[0];
        assert_eq!(
            shape(turn),
            [
                "activity",
                "text",
                "visual",
                "child",
                "denied",
                "warning",
                "permission",
                "question",
                "text"
            ]
        );
        assert_eq!(activity(&turn.items[0]).step_count, 3);
        assert_eq!(turn.hidden, None);
    }

    #[test]
    fn hide_successful_lists_and_counts_only_what_failed() {
        let (mut screen, _) = mixed(TurnStatus::Completed, HideSuccessful);
        let v = opened_view(&mut screen);
        let turn = &v.turns[0];
        assert!(ALWAYS.iter().all(|k| shape(turn).contains(k)));
        let line = activity(&turn.items[0]);
        assert_eq!(line.step_count, 1);
        assert_eq!(line.steps.len(), 1);
        assert_eq!(line.steps[0].kind, ActivityKind::Command);
        assert_eq!(line.counts.len(), 1);
        assert_eq!(hidden_label(turn), Some("2 steps hidden"));
        assert_eq!(turn.hidden.as_ref().map(|h| h.at), Some(1));
    }

    #[test]
    fn hide_successful_draws_no_line_when_nothing_failed() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_visibility(HideSuccessful);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let events = vec![
            tool_call(1, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(2, &t, "r", "x"),
            text(3, &t, "Done."),
        ];
        open(&mut screen, page(vec![(t, events)], None, 3));
        let turn = &view(&screen).turns[0];
        assert_eq!(shape(turn), ["text"]);
        assert_eq!(hidden_label(turn), Some("1 step hidden"));
    }

    #[test]
    fn hide_all_draws_no_activity_line() {
        let (screen, _) = mixed(TurnStatus::Completed, HideAll);
        let turn = &view(&screen).turns[0];
        assert_eq!(
            shape(turn),
            [
                "text",
                "visual",
                "child",
                "denied",
                "warning",
                "permission",
                "question",
                "text"
            ]
        );
        assert_eq!(hidden_label(turn), Some("3 steps hidden"));
    }

    #[test]
    fn zen_keeps_the_final_reply_and_what_always_shows() {
        let (screen, _) = mixed(TurnStatus::Completed, Zen);
        let turn = &view(&screen).turns[0];
        assert_eq!(
            shape(turn),
            ["denied", "warning", "permission", "question", "text"]
        );
        assert_eq!(
            hidden_label(turn),
            Some("3 steps, 1 message and 2 cards hidden")
        );
        assert_eq!(turn.prompt, "go");
    }

    #[test]
    fn a_turn_that_failed_or_was_stopped_shows_whole_in_every_mode() {
        for status in [
            TurnStatus::Failed,
            TurnStatus::Cancelled,
            TurnStatus::Interrupted,
        ] {
            for mode in ActivityVisibility::ALL {
                let (screen, _) = mixed(status, mode);
                let turn = &view(&screen).turns[0];
                assert_eq!(shape(turn).len(), 9, "{status:?} {mode:?}");
                assert_eq!(turn.hidden, None, "{status:?} {mode:?}");
                assert!(turn.failure.is_some() || status == TurnStatus::Cancelled);
            }
        }
    }

    #[test]
    fn errors_and_usage_limits_show_in_every_mode() {
        for outcome in [
            json!({"status": "error", "message": "boom"}),
            json!({"status": "usageLimited", "window": "5h", "resetsAt": null}),
        ] {
            for mode in ActivityVisibility::ALL {
                let chat = chat("c", 1, false);
                let mut screen = online(&chat);
                screen.set_visibility(mode);
                let t = turn(chat.id, 1, TurnStatus::Completed, "go");
                let mut events = mixed_events(&t);
                events.push(event(
                    17,
                    &t,
                    "finished",
                    json!({"kind": "finished", "outcome": outcome}),
                ));
                open(&mut screen, page(vec![(t, events)], None, 17));
                let turn = &view(&screen).turns[0];
                assert!(turn.failure.is_some(), "{mode:?}");
                assert_eq!(turn.hidden, None, "{mode:?}");
            }
        }
    }

    #[test]
    fn pending_permissions_and_questions_show_in_every_mode_and_the_strip_keeps_saying() {
        for mode in ActivityVisibility::ALL {
            let chat = chat("c", 1, false);
            let mut screen = online(&chat);
            screen.set_visibility(mode);
            let t = turn(chat.id, 1, TurnStatus::Running, "go");
            let events = vec![
                tool_call(1, &t, "r", "Read", json!({"file_path": "a.rs"})),
                tool_result(2, &t, "r", "x"),
                requested(3, &t, "p", "Write", json!({"file_path": "z"})),
                asked(4, &t, "q"),
                tool_call(5, &t, "g", "Grep", json!({"pattern": "needle"})),
            ];
            open(&mut screen, page(vec![(t, events)], None, 5));
            started(&mut screen);
            let v = view(&screen);
            let shown = shape(&v.turns[0]);
            assert!(shown.contains(&"permissionPrompt"), "{mode:?}");
            assert!(shown.contains(&"questionPrompt"), "{mode:?}");
            // The step in flight is not a successful one.
            if mode == HideSuccessful {
                let line = activity(&v.turns[0].items[0]);
                assert_eq!(line.step_count, 1);
                assert!(line.running);
            }
            assert!(v.status_strip.doing.is_some(), "{mode:?}");

            // With nothing to wait for, the strip names the step even where no line draws it.
            let chat = crate::chat_list::tests::chat("d", 2, false);
            let mut screen = online(&chat);
            screen.set_visibility(mode);
            let t = turn(chat.id, 1, TurnStatus::Running, "go");
            let events = vec![tool_call(1, &t, "g", "Grep", json!({"pattern": "needle"}))];
            open(&mut screen, page(vec![(t, events)], None, 1));
            started(&mut screen);
            let doing = view(&screen).status_strip.doing.expect("doing");
            assert!(doing.contains("needle"), "{mode:?}: {doing}");
        }
    }

    #[test]
    fn a_hidden_turn_opens_and_closes_without_changing_the_choice() {
        let (mut screen, t) = mixed(TurnStatus::Completed, Zen);
        let toggle = Event::ToggleHiddenSteps {
            turn_id: t.id.to_string(),
        };
        screen.update(toggle.clone());
        let v = view(&screen);
        let turn = &v.turns[0];
        assert_eq!(shape(turn).len(), 9);
        assert_eq!(
            activity(&turn.items[0]).steps.len(),
            3,
            "its line opens too"
        );
        assert_eq!(
            hidden_label(turn),
            Some("Hide 3 steps, 1 message and 2 cards")
        );
        assert_eq!(screen.visibility, Zen);
        screen.update(toggle.clone());
        assert_eq!(shape(&view(&screen).turns[0]).len(), 5);
        // A new choice closes what was opened.
        screen.update(toggle);
        screen.set_visibility(HideAll);
        assert_eq!(
            hidden_label(&view(&screen).turns[0]),
            Some("3 steps hidden")
        );
    }

    #[test]
    fn zen_hides_a_running_turns_text_until_it_finishes() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_visibility(Zen);
        let t = turn(chat.id, 1, TurnStatus::Running, "go");
        let events = vec![text(1, &t, "Let me look.")];
        open(&mut screen, page(vec![(t, events)], None, 1));
        let turn = &view(&screen).turns[0];
        assert!(turn.items.is_empty());
        assert_eq!(hidden_label(turn), Some("1 message hidden"));
    }

    #[test]
    fn fold_all_still_works_over_what_shows() {
        let (mut screen, _) = mixed(TurnStatus::Completed, HideSuccessful);
        screen.update(Event::ToggleAllActivityGroups);
        assert!(activity(&view(&screen).turns[0].items[0]).open);
        screen.update(Event::ToggleAllActivityGroups);
        assert!(!activity(&view(&screen).turns[0].items[0]).open);
        screen.set_visibility(HideAll);
        screen.update(Event::ToggleAllActivityGroups);
        screen.set_visibility(ShowAll);
        assert!(!activity(&view(&screen).turns[0].items[0]).open);
    }

    #[test]
    fn edit_steps_of_every_driver_offer_each_files_diff() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, TurnStatus::Completed, "edit");
        let calls = [
            // Claude.
            (
                "Edit",
                json!({"file_path": "/work/api/src/lib.rs", "old_string": "a", "new_string": "b"}),
            ),
            // Codex: several files in one step, one of them outside the thread.
            (
                "file_change",
                json!({"changes": [
                    {"path": "/work/web/a.ts", "kind": "update"},
                    {"path": "/work/api/b.rs", "kind": "add"},
                    {"path": "/etc/hosts", "kind": "update"},
                ]}),
            ),
            // An ACP agent, as the daemon maps its edit.
            ("Edit", json!({"file_path": "/work/web/c.ts"})),
            // A relative path is taken from the working directory.
            ("edit", json!({"path": "d.rs"})),
            // Outside the thread's repositories: no action.
            ("Write", json!({"file_path": "../elsewhere/e.rs"})),
            ("Read", json!({"file_path": "/work/api/src/lib.rs"})),
        ];
        let events = calls
            .into_iter()
            .zip(0..)
            .map(|((name, input), n)| tool_call(n + 1, &t, &format!("c{n}"), name, input))
            .collect();
        open(&mut screen, page(vec![(t, events)], None, 6));
        let mut session = session_of(&chat);
        for (target, (name, working)) in session
            .targets
            .iter_mut()
            .zip([("api", true), ("web", false)])
        {
            target.path = format!("/work/{name}");
            target.display_name = name.to_owned();
            target.is_working_directory = working;
        }
        screen.session = Some(session);
        let line_id = activity_of(&view(&screen)).id.clone();
        screen.update(Event::ToggleActivityGroup { group_id: line_id });
        let v = view(&screen);
        let steps = &activity_of(&v).steps;
        let names: Vec<Vec<&str>> = steps
            .iter()
            .map(|s| {
                s.files
                    .iter()
                    .map(|f| f.accessible_label.as_str())
                    .collect()
            })
            .collect();
        assert_eq!(
            names,
            [
                vec!["Open diff of src/lib.rs in api"],
                vec!["Open diff of a.ts in web", "Open diff of b.rs in api"],
                vec!["Open diff of c.ts in web"],
                vec!["Open diff of d.rs in api"],
                vec![],
                vec![],
            ]
        );
        assert_eq!(steps[1].files[0].path, "/work/web/a.ts");
        assert_eq!(steps[1].kind, ActivityKind::Edit);
        assert_eq!(steps[1].target, "/work/web/a.ts +2 more");
    }

    #[test]
    fn a_finished_turn_that_edited_files_links_to_its_changes_only_with_a_snapshot() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let edited = turn(chat.id, 1, TurnStatus::Completed, "edit");
        let quiet = turn(chat.id, 2, TurnStatus::Completed, "look");
        let events = vec![
            tool_call(
                1,
                &edited,
                "c1",
                "Edit",
                json!({"file_path": "/work/api/a.rs"}),
            ),
            tool_call(
                2,
                &edited,
                "c2",
                "Edit",
                json!({"file_path": "/work/api/b.rs"}),
            ),
        ];
        open(
            &mut screen,
            page(
                vec![(edited.clone(), events), (quiet.clone(), vec![])],
                None,
                2,
            ),
        );
        let mut session = session_of(&chat);
        session.targets[0].path = "/work/api".to_owned();
        session.targets[0].is_working_directory = true;
        screen.session = Some(session);
        // No snapshot is known yet: no link, and the step opens the branch's diff.
        assert!(view(&screen).turns.iter().all(|t| t.changes_link.is_none()));
        let effects = screen.update(Event::Changes {
            chat_id: None,
            event: chat_changes::Event::Opened,
        });
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load: {effects:?}");
        };
        screen.update(Event::Changes {
            chat_id: Some(chat.id),
            event: chat_changes::Event::Loaded {
                generation: *generation,
                outcome: Ok(ot_client::ChatChanges {
                    groups: Vec::new(),
                    snapshot_turns: vec![quiet.id, edited.id],
                }),
            },
        });
        let v = view(&screen);
        let link = v.turns[0].changes_link.as_ref().expect("a link");
        assert_eq!(link.label, "View changes (2 files)");
        assert_eq!(
            link.base,
            chat_changes::ChangesBaseChoice::Turn {
                turn_id: edited.id.to_string()
            }
        );
        assert!(v.turns[1].changes_link.is_none(), "no edits, no link");
        let line_id = activity_of(&v).id.clone();
        screen.update(Event::ToggleActivityGroup { group_id: line_id });
        let v = view(&screen);
        assert_eq!(
            activity_of(&v).steps[0].files[0].turn_id,
            Some(edited.id.to_string())
        );
    }

    /// A thread with one running turn that wrote `file` (none when `None`), auto-open set to `on`,
    /// and the turn then completed. Returns the screen and the effects of the finish.
    fn finish_turn(on: bool, file: Option<&str>) -> (ConversationScreen, ChatTurn, Vec<Effect>) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_auto_open_changes(on);
        let running = turn(chat.id, 1, TurnStatus::Running, "edit");
        let events = file
            .map(|f| tool_call(1, &running, "c1", "Edit", json!({"file_path": f})))
            .into_iter()
            .collect();
        open(&mut screen, page(vec![(running.clone(), events)], None, 1));
        started(&mut screen);
        let mut session = session_of(&chat);
        session.targets[0].path = "/work/api".to_owned();
        session.targets[0].is_working_directory = true;
        screen.session = Some(session);
        let mut done = running;
        done.status = TurnStatus::Completed;
        let effects = screen.update(Event::TurnChanged { turn: done.clone() });
        (screen, done, effects)
    }

    #[test]
    fn a_finishing_turn_that_edited_files_opens_the_split_on_its_base_when_the_setting_is_on() {
        let (screen, turn, effects) = finish_turn(true, Some("/work/api/a.rs"));
        assert_eq!(
            screen.changes_pane(),
            chat_changes::SidePane::Changes.split()
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChatChanges { .. })),
            "{effects:?}"
        );
        assert_eq!(
            screen.changes.base_choice(),
            chat_changes::ChangesBaseChoice::Turn {
                turn_id: turn.id.to_string()
            }
        );
        // The composer keeps the keyboard: nothing here asks to focus anything.
        assert!(
            !effects.iter().any(|e| format!("{e:?}").contains("Focus")),
            "{effects:?}"
        );
    }

    #[test]
    fn auto_open_does_nothing_when_off_or_when_the_turn_changed_nothing() {
        let (screen, _, _) = finish_turn(false, Some("/work/api/a.rs"));
        assert_eq!(screen.changes_pane(), chat_changes::ThreadPane::Chat);
        let (screen, _, _) = finish_turn(true, None);
        assert_eq!(screen.changes_pane(), chat_changes::ThreadPane::Chat);
    }

    #[test]
    fn auto_open_leaves_changes_already_showing_alone() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_auto_open_changes(true);
        let running = turn(chat.id, 1, TurnStatus::Running, "edit");
        let events = vec![tool_call(
            1,
            &running,
            "c1",
            "Edit",
            json!({"file_path": "/work/api/a.rs"}),
        )];
        open(&mut screen, page(vec![(running.clone(), events)], None, 1));
        started(&mut screen);
        screen.restore_changes_pane(chat_changes::ThreadPane::Changes);
        let mut done = running;
        done.status = TurnStatus::Completed;
        screen.update(Event::TurnChanged { turn: done });
        assert_eq!(screen.changes_pane(), chat_changes::ThreadPane::Changes);
        assert_eq!(
            screen.changes.base_choice(),
            chat_changes::ChangesBaseChoice::default()
        );
    }

    fn activity_of(view: &ChatView) -> &ActivityGroupView {
        view.turns
            .iter()
            .flat_map(|t| &t.items)
            .find_map(|item| match item {
                TurnItemView::Activity { group } => Some(group),
                _ => None,
            })
            .expect("an activity line")
    }

    /// What the live region holds.
    fn said(screen: &ConversationScreen) -> String {
        view(screen).status_strip.announcement
    }

    /// A thread opened on `events`, its stream up, told to announce at `level`.
    fn listening(
        level: AnnouncementLevel,
        status: TurnStatus,
        events: impl Fn(&ChatTurn) -> Vec<ChatEvent>,
    ) -> (ConversationScreen, ChatTurn) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_announcement_level(level);
        let t = turn(chat.id, 1, status, "go");
        let events = events(&t);
        open(&mut screen, page(vec![(t.clone(), events)], None, 16));
        started(&mut screen);
        (screen, t)
    }

    /// Stream `events`, then let the wait to join them run out.
    fn hear(screen: &mut ConversationScreen, events: Vec<ChatEvent>) {
        for event in events {
            stream(screen, ChatStreamEvent::Event { event });
        }
        let generation = screen.stream_generation;
        screen.update(Event::AnnouncementDue { generation });
    }

    fn text_event(id: i64, t: &ChatTurn, text: &str) -> ChatEvent {
        event(id, t, "text", json!({"kind": "text", "text": text}))
    }

    /// A message, a command that fails and a second one.
    fn work(t: &ChatTurn) -> Vec<ChatEvent> {
        vec![
            tool_call(20, t, "a", "Bash", json!({"command": "cargo test"})),
            event(
                21,
                t,
                "toolResult",
                json!({"kind": "toolResult", "id": "a", "output": "boom", "isError": true}),
            ),
            tool_call(22, t, "b", "Read", json!({"file_path": "src/lib.rs"})),
            text_event(23, t, "I **fixed** it:\n\n```sh\nls\n```"),
        ]
    }

    #[test]
    fn each_announcement_level_says_its_share() {
        let message = "I fixed it: Code block.";
        for (level, expected) in [
            (AnnouncementLevel::StatusOnly, String::new()),
            (AnnouncementLevel::Messages, message.to_owned()),
            (
                AnnouncementLevel::Everything,
                format!(
                    "Running cargo test. Failed: Bash cargo test. Reading src/lib.rs. {message}"
                ),
            ),
        ] {
            let (mut screen, t) = listening(level, TurnStatus::Running, |_| Vec::new());
            hear(&mut screen, work(&t));
            assert_eq!(said(&screen), expected, "{level:?}");
        }
    }

    #[test]
    fn a_hidden_activity_line_is_announced_all_the_same() {
        let (mut screen, t) = listening(AnnouncementLevel::Everything, TurnStatus::Running, |_| {
            Vec::new()
        });
        screen.set_visibility(Zen);
        hear(
            &mut screen,
            vec![tool_call(20, &t, "a", "Bash", json!({"command": "ls"}))],
        );
        assert_eq!(said(&screen), "Running ls.");
    }

    #[test]
    fn requests_questions_and_errors_are_announced_at_every_level() {
        for level in AnnouncementLevel::ALL {
            let (mut screen, t) = listening(level, TurnStatus::Running, |_| Vec::new());
            let ask = event(
                20,
                &t,
                "permissionRequested",
                json!({"kind": "permissionRequested", "requestId": "r", "tool": "Bash",
                    "input": {"command": "rm -r build"}}),
            );
            hear(&mut screen, vec![ask]);
            assert_eq!(
                said(&screen),
                "Permission needed. Run this command? rm -r build.",
                "{level:?}"
            );
            let question = event(
                21,
                &t,
                "questionAsked",
                json!({"kind": "questionAsked", "requestId": "q",
                    "questions": [{"question": "Which branch?", "header": "Branch",
                        "options": [], "multiSelect": false}]}),
            );
            hear(&mut screen, vec![question]);
            assert_eq!(said(&screen), "The agent asks: Which branch?", "{level:?}");
            let failed = event(
                22,
                &t,
                "finished",
                json!({"kind": "finished", "outcome": {"status": "error", "message": "no network"}}),
            );
            hear(&mut screen, vec![failed]);
            assert_eq!(said(&screen), "Error: no network.", "{level:?}");
        }
    }

    #[test]
    fn a_request_answered_before_it_is_said_is_not() {
        let (mut screen, t) = listening(AnnouncementLevel::StatusOnly, TurnStatus::Running, |_| {
            Vec::new()
        });
        let ask = event(
            20,
            &t,
            "permissionRequested",
            json!({"kind": "permissionRequested", "requestId": "r", "tool": "Bash",
                "input": {"command": "ls"}}),
        );
        let answer = event(
            21,
            &t,
            "permissionResolved",
            json!({"kind": "permissionResolved", "requestId": "r", "decision": {"behavior": "allow"},
                "by": "rule"}),
        );
        hear(&mut screen, vec![ask, answer]);
        assert_eq!(said(&screen), "");
    }

    #[test]
    fn streaming_text_and_loading_history_announce_nothing() {
        let (mut screen, t) = listening(AnnouncementLevel::Everything, TurnStatus::Running, work);
        assert_eq!(said(&screen), "", "opening a thread");
        stream(
            &mut screen,
            ChatStreamEvent::Delta {
                chat_id: t.chat_id,
                turn_id: t.id,
                text: "Half a sent".to_owned(),
            },
        );
        assert_eq!(said(&screen), "", "streaming");
        let older = turn(t.chat_id, 0, TurnStatus::Completed, "before");
        let events = vec![text_event(5, &older, "Long ago.")];
        screen.earlier = Some(1);
        screen.update(Event::LoadEarlier);
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            before: Some(1),
            chat: None,
            page: page(vec![(older, events)], None, 16),
        });
        let due = screen.stream_generation;
        screen.update(Event::AnnouncementDue { generation: due });
        assert_eq!(said(&screen), "", "loading older turns");
    }

    #[test]
    fn a_change_of_state_is_said_once_and_joins_the_message_before_it() {
        let (mut screen, t) = listening(AnnouncementLevel::Messages, TurnStatus::Running, |_| {
            Vec::new()
        });
        assert_eq!(said(&screen), "");
        let done = ChatTurn {
            status: TurnStatus::Completed,
            ..t.clone()
        };
        hear(
            &mut screen,
            vec![
                text_event(20, &t, "All done."),
                event(21, &t, "turnUpdated", json!({"turn": done})),
            ],
        );
        assert_eq!(said(&screen), "All done. Done.");
    }
}
