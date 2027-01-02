//! The `chat_turn` job handler.

use ot_trace::Ending;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ot_agents::Steer;
use ot_agents::device_grant::DeviceGrant;
use ot_agents::mcp::{
    BROWSER_SYSTEM_PROMPT, DEVICES_MCP_NAME, DEVICES_SYSTEM_PROMPT, DevicesMcp, McpContext,
    PreparedMcp,
};
use ot_agents::process::{self, Input, RunError};
use ot_agents::{
    AccountResolver, AgentDriver, AgentEvent, Drivers, Outcome, PermissionDecision, PermissionMode,
    RunRequest, Session, SubagentOutcome,
};
use ot_api::domain::with_preamble;
use ot_git::Git;
use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{
    AttachmentMime, BUILTIN_MCP_NAME, CONTEXT_TEXT_MAX_BYTES, Chat, ChatAccess, ChatAgentEvent,
    ChatId, ChatRunOutcome, ChatTurn, ChatTurnId, ChildState, DriverCapabilities, McpToolset,
    McpToolsets, NewChatTurn, PermissionAnswer, PermissionRequest, PermissionResolvedBy, PlanId,
    ProjectWorktreeDefaults, QuestionAnswers, QuestionFiles, RESTART_RESUME_PROMPT,
    RESTART_RESUME_WINDOW_MS, RepositoryId, SUBAGENT_ENDED_EVENT, SUBAGENT_STARTED_EVENT,
    SettingKey, SettingsScope, SubagentEnded, SubagentStarted, TaskId, TurnPrUrl, TurnStatus,
    WorktreeRequest, WorktreeSettings, goal_instruction, unhideable_skills_warning,
};
use ot_store::{
    CHAT_TURN_JOB, LiveOutput, Refusal, Store, StoreError, StoredAttachment, TurnReport,
};
use ot_textgen::{TextContext, TextGen, TextKind};

use crate::added_repositories::apply_pending_repositories;
use crate::linked_issues::{IssueReader, linked_issue_block, with_linked_issues};
use crate::prepared::PreparedWorktrees;
use crate::scrub_event::scrub_event;
use crate::text_attachments::{text_attachment_block, with_text_attachments};
use crate::turn_files;
use crate::worktrees::{
    WorktreeError, create_turn_worktrees_from, primary_checkout, set_up_reused_worktrees,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;
use tracing::field::Empty;

/// How long a request in a turn an automation started waits for an answer before it is refused.
const UNATTENDED_WAIT: Duration = Duration::from_secs(10 * 60);

/// What the agent is told when nobody answered its permission request.
const UNANSWERED_REQUEST: &str = "Nobody answered this permission request: this is an unattended \
    automation run. Do not retry the same command. Use only the allowed commands, each as its own \
    plain command, not combined with others. If the work cannot be done that way, finish and say \
    what could not be done.";

/// What the agent is told when nobody answered its question.
const UNANSWERED_QUESTION: &str = "No answer came: this is an unattended automation run. Do not ask \
    again. Go on without the answer where that is safe, using only the allowed commands, each as \
    its own plain command, or finish and say what could not be done.";

/// A `chat_turn` job's payload, as the store writes it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnPayload {
    pub chat_id: ChatId,
    pub turn_id: ChatTurnId,
}

/// Runner timing, and where an automation turn's new worktrees go.
#[derive(Clone, Debug)]
pub struct ChatConfig {
    /// How often a running turn checks whether a cancel was requested.
    pub cancel_poll: Duration,
    /// How often a turn waiting behind a running turn of its chat looks again.
    pub busy_poll: Duration,
    /// How long a turn an automation started waits for an answer to a permission request or a
    /// question before it is refused. A turn a person started waits with no limit.
    pub unattended_wait: Duration,
    /// New worktrees for automation turns are created here (the plan runs' root).
    pub worktrees_root: PathBuf,
    /// The built-in worktree settings: where the first repository's location setting resolves
    /// against for a thread of several repositories (OT plan a2a61f62).
    pub worktree_defaults: WorktreeSettings,
    /// The worktrees made while a first message is typed (OT plan 01a2bf4f), for its turn to take
    /// over; `None` prepares none.
    pub prepared: Option<PreparedWorktrees>,
    /// The git program.
    pub git: OsString,
    /// Where the checkouts new worktrees are cloned from live (the `fast_clone` setting); `None`
    /// makes every worktree with a normal checkout.
    pub worktree_caches: Option<PathBuf>,
    /// Where the MCP servers' secrets come from (OT plan c95247a4).
    pub mcp: McpContext,
    /// Writes a chat's title after its first turn (plan 01a23a7f); disabled by default, which
    /// keeps the title derived from the first prompt.
    pub textgen: TextGen,
    /// How many turns' snapshots a chat keeps (OT plan a2a61f62, decision 16).
    pub snapshot_turns_kept: usize,
}

impl Default for ChatConfig {
    fn default() -> Self {
        Self {
            cancel_poll: Duration::from_millis(250),
            busy_poll: Duration::from_millis(250),
            unattended_wait: UNATTENDED_WAIT,
            worktrees_root: std::env::temp_dir().join("ot-worktrees"),
            worktree_defaults: WorktreeSettings::built_in(
                std::env::temp_dir().join("ot-worktrees").to_string_lossy(),
            ),
            prepared: None,
            git: "git".into(),
            worktree_caches: None,
            mcp: McpContext::default(),
            textgen: TextGen::disabled(),
            snapshot_turns_kept: crate::snapshots::SNAPSHOT_TURNS_KEPT,
        }
    }
}

/// Executes `chat_turn` jobs.
#[derive(Clone, Debug)]
pub struct ChatRunner {
    store: Store,
    drivers: Drivers,
    git: Git,
    config: ChatConfig,
    /// Which account a turn bills, resolved in the background as it starts.
    accounts: AccountResolver,
    /// Reads a linked issue afresh for the turn that sends it.
    issues: IssueReader,
}

/// What [`ChatRunner::recover_from_overflow`] knows about the run that overflowed.
struct Fresh {
    /// A fresh session can help: the run continued an earlier session and nothing was retried yet.
    possible: bool,
    /// The run was already the retry.
    retried: bool,
    /// The run called a tool that may have changed something.
    changed: bool,
    /// The chat has `get_chat`, so the fresh session's history may point at it.
    get_chat: bool,
}

/// What to do about a run that overflowed the context window.
enum Recovery {
    /// `request` now starts a fresh session: run it again.
    Retry,
    /// Do not run it again; the turn fails with this text.
    Stop(String),
}

/// Whether a tool only reads. Anything not listed counts as one that may change something, so a
/// run's prompt is never sent again after an unknown tool.
fn is_read_only_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "read"
            | "grep"
            | "glob"
            | "ls"
            | "webfetch"
            | "websearch"
            | "todowrite"
            | "toolsearch"
            | "read_file"
            | "list_dir"
            | "view"
            | "find"
            | "search"
            | "web_search"
            | "fetch"
    )
}

/// How the agent process stopped being watched.
enum Ended {
    Exited(Result<process::Exit, RunError>),
    Cancelled,
    LeaseLost,
}

/// A request recorded and not yet answered to the agent.
struct Waiting {
    request_id: String,
    since: Instant,
    /// Recorded after an earlier request had expired: refused without a wait of its own.
    at_once: bool,
    /// The tool's input as the agent sent it, when the stored one had a secret taken out of it: an
    /// allow hands it back unchanged.
    input: Option<serde_json::Value>,
}

/// Whether anyone answers a turn's requests, and so how long one waits. Kept over a turn's retry.
#[derive(Clone, Copy, Default)]
struct Attendance {
    /// How long a request waits; `None` is no limit (a turn a person started).
    wait: Option<Duration>,
    /// A request expired, and the user has answered none since.
    absent: bool,
    /// When the user last answered a request: the ones still open wait in full from then.
    answered: Option<Instant>,
}

impl Attendance {
    fn waiting(&self, request_id: String) -> Waiting {
        Waiting {
            request_id,
            since: Instant::now(),
            at_once: self.absent,
            input: None,
        }
    }

    fn user_answered(&mut self) {
        self.absent = false;
        self.answered = Some(Instant::now());
    }

    fn expired(&self, waiting: &Waiting) -> bool {
        let Some(wait) = self.wait else {
            return false;
        };
        if waiting.at_once && self.absent {
            return true;
        }
        let since = self
            .answered
            .map_or(waiting.since, |at| at.max(waiting.since));
        since.elapsed() >= wait
    }
}

/// What a run's events added up to.
#[derive(Default)]
struct Seen {
    finished: Option<(Outcome, Option<f64>)>,
    /// The run's final answer text: `Finished`'s result, else the last complete text block.
    result: Option<String>,
    /// Set when the CLI compacted the session natively, with its summary when it gave one.
    compacted: Option<Option<String>>,
    /// Permission requests recorded and not yet answered to the agent, oldest first. The answer
    /// is read back from the store on each cancel poll.
    waiting: Vec<Waiting>,
    /// Whether anyone is answering them.
    attendance: Attendance,
    /// Requests the store could not record: refused to the agent on the next poll, so it is
    /// never left waiting on a prompt nobody can see.
    unrecorded: Vec<String>,
    /// The pull request the turn opened, from its events so far.
    pr: TurnPrUrl,
    /// Whether the run called a tool that may have changed something: an edit, a command, an MCP
    /// call, or any tool this does not know to be read-only. A context overflow after one is
    /// never answered by sending the prompt again on its own.
    changed: bool,
    /// The subagents the agent started itself, by the id its driver gave them (OT plan 95d8cd91).
    subagents: std::collections::HashMap<String, NativeThread>,
    /// The subagent each of its tool calls belongs to, so a permission request is labelled.
    call_owner: std::collections::HashMap<String, String>,
    /// The queued messages handed to this run, so none is sent twice.
    sent_steers: std::collections::HashSet<ChatTurnId>,
    /// A steered message was taken.
    steered: bool,
}

/// One native subagent's thread while its turn runs.
struct NativeThread {
    chat: ChatId,
    turn: ChatTurnId,
    /// The chat whose transcript holds its card, and that chat's turn.
    card_chat: ChatId,
    card_turn: ChatTurnId,
    title: String,
    steps: u32,
    ended: bool,
}

impl ChatRunner {
    #[must_use]
    pub fn new(store: Store, drivers: Drivers, config: ChatConfig) -> Self {
        let accounts = AccountResolver::drivers(drivers.clone());
        Self {
            store,
            drivers,
            git: Git::new(config.git.clone()).with_worktree_caches(config.worktree_caches.clone()),
            config,
            accounts,
            issues: IssueReader::default(),
        }
    }

    /// Read linked issues through `issues` (the daemon's trackers; a stub in tests). Without one,
    /// a linked issue goes as its stored title and URL.
    #[must_use]
    pub fn with_issue_reader(mut self, issues: IssueReader) -> Self {
        self.issues = issues;
        self
    }

    /// Resolve the account a turn bills through `accounts` instead of the drivers' own probes
    /// (tests give a stub).
    #[must_use]
    pub fn with_account_resolver(mut self, accounts: AccountResolver) -> Self {
        self.accounts = accounts;
        self
    }

    /// Resolve the account `driver` bills in the background and stamp turn `id` with it.
    fn attach_account(&self, id: ChatTurnId, driver: String) {
        let (store, accounts) = (self.store.clone(), self.accounts.clone());
        tokio::spawn(async move {
            let account = accounts.resolve(&driver).await;
            if let Some(identity) = account.identity()
                && let Err(err) = store.attach_chat_turn_account(id, identity).await
            {
                tracing::warn!(turn = %id, error = %err, "could not record the turn's agent account");
            }
        });
    }

    async fn run_job(
        &self,
        payload: ChatTurnPayload,
        cancel: &CancellationToken,
    ) -> Result<(), HandlerError> {
        let Some(mut turn) = self.turn(payload.turn_id).await? else {
            return Ok(());
        };
        match turn.status {
            // Cancelled (or otherwise settled) before the job was claimed.
            status if status.is_settled() => return Ok(()),
            // Only a dead runner leaves a turn RUNNING at a claim: never re-run the prompt. This
            // is the startup sweep: a request it left unanswered is marked so too.
            TurnStatus::Running => {
                self.resolve_pending(turn.id, PermissionResolvedBy::Interrupted)
                    .await;
                self.settle_without_end_snapshot(
                    &turn,
                    TurnStatus::Interrupted,
                    Some("the daemon stopped while this turn was running"),
                    None,
                    None,
                    false,
                )
                .await;
                self.continue_after_restart(&turn).await;
                return Ok(());
            }
            _ => {}
        }

        // One turn at a time per chat: send-now can write a job while another turn runs.
        while self.another_running(&turn).await? {
            tokio::select! {
                () = tokio::time::sleep(self.config.busy_poll) => {}
                () = cancel.cancelled() => return Err(HandlerError::retry("the lease was lost")),
            }
            match self.turn(turn.id).await? {
                Some(fresh) if !fresh.status.is_settled() => turn = fresh,
                _ => return Ok(()),
            }
        }

        // The turn starts at once; the account it bills is stamped when the probe answers, which
        // can take its full timeouts on a CLI that hangs. A probe that cannot tell leaves it
        // unset: it never fails or delays the turn.
        let started = self
            .store
            .start_chat_turn(turn.id)
            .await
            .map_err(retryable)?;
        if let Some(chat) = self
            .store
            .get_chat(started.chat_id)
            .await
            .map_err(retryable)?
        {
            self.attach_account(started.id, chat.driver);
        }

        let ending = Ending::new(tracing::info_span!(
            "turn",
            driver = Empty,
            model = started.model.as_deref(),
            thread_id = %started.chat_id,
            first_event_ms = Empty,
            outcome = Empty,
            error_code = Empty,
        ));
        let id = started.id;
        let ran = self
            .run_started(started, cancel)
            .instrument(ending.span().clone())
            .await;
        // The turn's own status says how it went, whichever way it was settled.
        match self.store.get_chat_turn(id).await {
            _ if ran.is_err() => ending.error("failed"),
            Ok(Some(turn)) => match turn.status {
                TurnStatus::Completed => ending.ok(),
                TurnStatus::Cancelled => ending.cancelled(),
                TurnStatus::Failed => ending.error("failed"),
                TurnStatus::Interrupted => ending.error("interrupted"),
                _ => ending.error("unsettled"),
            },
            _ => ending.error("unknown"),
        }
        ran
    }

    /// [`Self::run_job`] from the point the turn has started, inside its trace span.
    async fn run_started(
        &self,
        started: ChatTurn,
        cancel: &CancellationToken,
    ) -> Result<(), HandlerError> {
        let began = Instant::now();
        let mut first_event = true;
        let Some(chat) = self
            .store
            .get_chat(started.chat_id)
            .await
            .map_err(retryable)?
        else {
            self.settle(&started, TurnStatus::Failed, Some("the chat is gone"), None)
                .await;
            return Ok(());
        };
        tracing::Span::current().record("driver", chat.driver.as_str());
        // Switched off here (`agents.enabled`), perhaps while the turn waited: before a worktree is
        // made for it. A turn that is already running is never asked again.
        let refused = match self.store.turn_agent_off(&started, &chat.driver).await {
            Ok(off) => off.map(|off| off.refusal(&self.drivers.name_of(&chat.driver))),
            Err(err) => Some(format!("could not read which agents are turned on: {err}")),
        };
        if let Some(message) = refused {
            self.settle(&started, TurnStatus::Failed, Some(&message), None)
                .await;
            return Ok(());
        }
        let started = match self.ensure_worktree(&started, cancel).await {
            Ok(turn) => turn,
            Err(WorktreeError::Cancelled) => {
                self.settle(
                    &started,
                    TurnStatus::Interrupted,
                    Some("the job's lease was lost while this turn was starting"),
                    None,
                )
                .await;
                return Ok(());
            }
            Err(WorktreeError::CheckOutRefused(why)) => {
                // First: a run that is settled stays as it is when its turn settles.
                if let Err(err) = self.store.skip_run_of_turn(started.id, &why).await {
                    tracing::warn!(%err, turn = %started.id, "could not mark a run skipped");
                }
                self.settle(&started, TurnStatus::Cancelled, Some(&why), None)
                    .await;
                return Ok(());
            }
            Err(err @ (WorktreeError::Failed(_) | WorktreeError::BranchesTaken { .. })) => {
                self.settle(&started, TurnStatus::Failed, Some(&err.to_string()), None)
                    .await;
                return Ok(());
            }
        };
        // A new worktree thread gave the chat its targets and thread folder just now.
        let chat = if started.targets == chat.targets {
            chat
        } else {
            self.store
                .get_chat(started.chat_id)
                .await
                .map_err(retryable)?
                .unwrap_or(chat)
        };
        // Repositories added to the thread since its last turn join it now (OT plan a2a61f62,
        // decision 11). One that cannot be added is a warning; it never fails the turn.
        let applied = apply_pending_repositories(
            &self.store,
            &self.git,
            &self.config.worktree_defaults,
            &chat,
            &started,
            cancel,
        )
        .await;
        let (started, chat, added) = match applied {
            Ok(applied) if applied.is_empty() => (started, chat, applied),
            Ok(applied) => {
                for failure in &applied.failures {
                    self.warn(&started, failure).await;
                }
                for notice in &applied.notices {
                    self.warn_notice(&started, notice).await;
                }
                let turn = self
                    .store
                    .get_chat_turn(started.id)
                    .await
                    .map_err(retryable)?
                    .unwrap_or(started);
                let chat = self
                    .store
                    .get_chat(turn.chat_id)
                    .await
                    .map_err(retryable)?
                    .unwrap_or(chat);
                (turn, chat, applied)
            }
            Err(WorktreeError::Cancelled) => {
                self.settle(
                    &started,
                    TurnStatus::Interrupted,
                    Some("the job's lease was lost while this turn was starting"),
                    None,
                )
                .await;
                return Ok(());
            }
            Err(err) => {
                let message = format!("could not add the thread's new repositories: {err}");
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        // Every target repository is snapshotted before the agent touches it (decision 16). A
        // repository that cannot be is a warning; the turn goes on without its snapshot.
        match crate::snapshots::snapshot_turn(
            &self.store,
            &self.git,
            &chat,
            &started,
            self.config.snapshot_turns_kept,
            cancel,
        )
        .await
        {
            Ok(warnings) => {
                for warning in &warnings {
                    self.warn(&started, warning).await;
                }
            }
            Err(err) => {
                tracing::warn!(%err, turn = %started.id, "could not record the turn's snapshots");
                self.warn(
                    &started,
                    &format!("could not record this turn's snapshots: {err}"),
                )
                .await;
            }
        }
        // A delegated chat never runs with more access than the chats above it allow now, nor a
        // script's chat with more than its automation allows, even if that was lowered after this
        // turn was sent (plans 01a2344c and 735b50a9).
        let mut started = started;
        if chat.parent_chat_id.is_some() || chat.command_run_id.is_some() {
            match self.store.access_ceiling(chat.id).await {
                Ok(Some(ceiling)) if started.access.exceeds(ceiling.access) => {
                    tracing::info!(
                        turn = %started.id,
                        from = started.access.as_str(),
                        to = ceiling.access.as_str(),
                        automation = ceiling.automation,
                        "lowering a turn's access to its chat's ceiling"
                    );
                    started.access = ceiling.access;
                }
                Ok(_) => {}
                Err(err) => {
                    let message = format!("could not read what limits the chat's access: {err}");
                    self.settle(&started, TurnStatus::Failed, Some(&message), None)
                        .await;
                    return Ok(());
                }
            }
        }
        let fork_from = match self.store.chat_fork_session(chat.id).await {
            Ok(fork_from) => fork_from,
            Err(err) => {
                let message = format!("could not read the chat's fork: {err}");
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        let sessions = match self.store.agent_sessions(chat.id).await {
            Ok(sessions) => sessions,
            Err(err) => {
                let message = format!("could not read the chat's sessions: {err}");
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        let latest = sessions.last();
        // A session a compaction reseeded starts from the summary of the one before it.
        let seed = latest
            .filter(|session| session.session_id.is_none())
            .and_then(|session| session.summary.clone());
        let seed_wanted = seed.is_none() && wants_handoff(&sessions);
        let compacting = latest.and_then(|session| session.compact_turn_seq) == Some(started.seq);
        let (request, files) = match self.request(&chat, fork_from, &started, seed).await {
            Ok(request) => request,
            Err(message) => {
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        let Some(driver) = self.drivers.get(&chat.driver) else {
            let message = format!("no agent driver named {:?}", chat.driver);
            self.settle(&started, TurnStatus::Failed, Some(&message), None)
                .await;
            return Ok(());
        };
        // A CLI the driver does not support (a Hermes whose skills it cannot guard) never starts.
        if let Some(message) = self.drivers.version_refusal(&chat.driver).await {
            self.settle(&started, TurnStatus::Failed, Some(&message), None)
                .await;
            return Ok(());
        }
        if let Err(message) = driver.before_run().await {
            self.settle(&started, TurnStatus::Failed, Some(&message), None)
                .await;
            return Ok(());
        }
        // Every access mode prompts on a driver that can be asked: full access approves tools
        // unasked, but a clarifying question still reaches the user, and only the user answers it.
        // The exception is a full-access turn an automation started: nobody is there to answer, so it
        // runs without prompts as before, and the CLI refuses a question rather than wait on it.
        let mut request = request;
        // A saved or inherited mode the driver does not offer (Auto, on one without a review) runs
        // in the highest offered mode below it, never a higher one; with none, the turn is refused.
        match driver.capabilities().access_for(started.access) {
            Some(access) if access != started.access => {
                self.warn(
                    &started,
                    &format!(
                        "{} does not offer {} access: this turn runs in {}",
                        driver.capabilities().name,
                        started.access.as_str(),
                        access.as_str()
                    ),
                )
                .await;
                started.access = access;
                request.permission = PermissionMode::from(access);
            }
            Some(_) => {}
            None => {
                let message = format!(
                    "{} does not offer {} access or any mode below it, so this turn was not run",
                    driver.capabilities().name,
                    started.access.as_str()
                );
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        }
        let unattended = self.unattended(started.id).await;
        request.permission_prompts = driver.capabilities().permission_prompts
            && !(started.access == ChatAccess::FullAccess && unattended);
        // A compaction's run is the compaction: a message waits for the next turn.
        request.steerable = !compacting
            && driver.capabilities().steer
            && driver.steers_run(request.permission, unattended);
        // The commands an automation allows travel with its turn (D2). A driver that cannot take
        // them refuses the run: running it without them would block the work and report success.
        match self.store.chat_turn_allowed_commands(started.id).await {
            Ok(commands) if commands.is_empty() => {}
            Ok(commands) if driver.capabilities().allowed_commands => {
                request.allowed_commands = commands;
            }
            Ok(_) => {
                let message = format!(
                    "{} cannot allow shell commands per run, but this automation lists some",
                    driver.capabilities().name
                );
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
            Err(err) => {
                let message = format!("could not read the turn's allowed commands: {err}");
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        }
        let repository_id = self.turn_repository(&started).await;
        // Only a driver that takes MCP servers is handed them; the rest would ignore them, so none
        // are prepared and the CLI's own configuration is left alone.
        // The thread's browser grant, kept until the turn ends: it names the chat the browser
        // server's tabs are reported under (plan 01a27bad), and dropping it ends that.
        let mut browser_grant = None;
        // Names this turn to `otd` when its agent asks for a secret (plan 01a2c5bb), until it ends.
        let mut turn_grant = None;
        // What the agent reaches the machine's devices with, when the thread may and the setting
        // allows it (plan 01a2a1bd). Dropping the grant at the turn's end ends that too.
        let devices = self.devices(&started, &chat).await;
        let mcp = if driver.capabilities().mcp {
            let extra = devices
                .as_ref()
                .map(|(devices, grant)| devices.instance_for(grant));
            let mut mcp = self
                .mcp(&started, &chat, repository_id, &mut browser_grant, extra)
                .await;
            match self.config.mcp.turn_grants.issue(chat.id, started.id) {
                Ok(grant) => {
                    mcp.with_turn_grant(&grant);
                    turn_grant = Some(grant);
                }
                Err(err) => {
                    tracing::warn!(%err, turn = %started.id, "no turn grant: the system gave no randomness");
                }
            }
            request.mcp = Some(mcp.resolution.clone());
            mcp
        } else {
            if chat.browser {
                tracing::warn!(
                    turn = %started.id,
                    driver = %chat.driver,
                    "the thread has the browser on, but its driver cannot take MCP servers"
                );
            }
            PreparedMcp::default()
        };
        // The handoff history points at `get_chat` only when this chat's ot-mcp serves it: the
        // built-in made it into the servers above, with the chats toolset.
        let get_chat = mcp
            .resolution
            .included
            .iter()
            .any(|server| server.name.as_str() == BUILTIN_MCP_NAME)
            && self
                .mcp_toolsets(&started, &chat)
                .await
                .has(McpToolset::Chats);
        // A session begun mid-thread with no summary to start from is told what came before.
        if seed_wanted
            && let Some(history) = self
                .handoff_history(
                    &chat,
                    &started,
                    &driver.capabilities(),
                    &request.prompt,
                    get_chat,
                    false,
                )
                .await
        {
            request.append_system_prompt =
                join_system_prompts(request.append_system_prompt.take(), Some(history));
        }
        // A driver may bring a browser of its own (Codex's in-app browser), which is not signed in.
        if mcp
            .resolution
            .included
            .iter()
            .any(|server| server.name.as_str() == ot_agents::mcp::BROWSER_MCP_NAME)
        {
            request.append_system_prompt = join_system_prompts(
                request.append_system_prompt.take(),
                Some(BROWSER_SYSTEM_PROMPT.to_owned()),
            );
        }
        if let Some((devices, _)) = &devices {
            let served = mcp
                .resolution
                .included
                .iter()
                .any(|server| server.name.as_str() == DEVICES_MCP_NAME);
            // A driver that takes no MCP servers has the same in `ot device`.
            let prompt = if served {
                DEVICES_SYSTEM_PROMPT.to_owned()
            } else {
                devices.cli_system_prompt()
            };
            request.append_system_prompt =
                join_system_prompts(request.append_system_prompt.take(), Some(prompt));
        }
        request.hidden_skills = self
            .hidden_skills(&started, repository_id, driver.capabilities())
            .await;
        // A compaction turn's prompt is the compaction itself: linked issues wait for the next.
        let linked = if compacting {
            Vec::new()
        } else {
            self.linked_issues(&started, &mut request).await
        };
        // The agent hears about the folders that joined, once, ahead of everything else. The
        // stored prompt (the transcript's) stays as typed. A compaction's prompt is the
        // compaction itself, so it carries no note.
        if !compacting && let Some(note) = added.note() {
            request.prompt = with_preamble(&note, &request.prompt);
        }
        // A rewind leaves a one-time note: the working trees are not as the agent left them.
        if !compacting {
            match self.store.take_chat_prompt_note(started.chat_id).await {
                Ok(Some(note)) => request.prompt = with_preamble(&note, &request.prompt),
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(%err, turn = %started.id, "could not read the chat's prompt note");
                }
            }
        }
        // The user's saves in the Files view since the last turn: told to the agent once, whatever
        // its driver. The stored prompt stays as typed.
        if !compacting
            && let Some(line) = crate::user_edits::take_user_edits_line(&self.store, &chat).await
        {
            request.prompt = with_preamble(&line, &request.prompt);
        }
        // A goal turn's reply decides whether the goal goes on (plan 01a29437): the agent is asked
        // to end it with the marker. The stored prompt (the transcript's) stays without it.
        if let Some(step) = started.goal_step {
            request.prompt = format!("{}\n\n{}", request.prompt, goal_instruction(step));
        }
        if !files.is_empty() && !driver.takes_extra_dirs() {
            let names: Vec<_> = files
                .iter()
                .map(|file| file.attachment.file_name.as_str())
                .collect();
            let message = format!(
                "{} cannot read files outside its working directory, so it cannot open {}: send again without them",
                driver.capabilities().name,
                names.join(", ")
            );
            self.settle(&started, TurnStatus::Failed, Some(&message), None)
                .await;
            return Ok(());
        }
        // The other files, and images scaled down, kept until the run ends.
        let staging = tokio::task::spawn_blocking(move || {
            let staging = turn_files::stage(&files, &mut request)?;
            Ok::<_, String>((staging, request))
        })
        .await
        .map_err(|err| format!("could not stage the attached files: {err}"))
        .and_then(|staged| staged);
        let (turn_staging, mut request) = match staging {
            Ok(staged) => staged,
            Err(message) => {
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        // Kept until the run ends: dropping it removes the staged images.
        let staged = match driver.stage_images(&mut request) {
            Ok(staged) => staged,
            Err(message) => {
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        // A question of this run may be answered with files, and the agent cannot be given a
        // folder once it has started: grant it an empty one now, kept until the run ends.
        let mut answer_files = None;
        if request.permission_prompts
            && driver.takes_extra_dirs()
            && driver
                .question_response("", &serde_json::Value::Null, &Default::default())
                .is_some()
        {
            match turn_files::TurnFiles::for_answers() {
                Ok(folder) => {
                    request.add_dirs.push(folder.dir().to_path_buf());
                    answer_files = Some(folder);
                }
                Err(err) => {
                    tracing::warn!(%err, turn = %started.id, "could not make a folder for answer files");
                }
            }
        }
        // A run that overflowed the context window may be run again, once, in a fresh session.
        let mut resumed = matches!(request.session, Session::Resume(_) | Session::Fork { .. });
        let mut retried = false;
        // What the turn says when its run overflowed and was not, or could not be, run again.
        let mut overflow: Option<String> = None;
        let mut total_cost: Option<f64> = None;
        let mut seen = Seen::default();
        seen.attendance.wait = unattended.then_some(self.config.unattended_wait);
        let ended = loop {
            // The command with the run's environment, its prompt moved to a file when the
            // arguments would be more than a process can be started with.
            let fitted = crate::prompt_file::fit(&*driver, &request, |request| {
                let mut spec = driver.command(request)?;
                spec.env.extend(mcp.env_extras());
                spec.env.push((
                    crate::CHAT_ID_ENV.into(),
                    started.chat_id.to_string().into(),
                ));
                spec.env.push((
                    crate::CHAT_TURN_ID_ENV.into(),
                    started.id.to_string().into(),
                ));
                // For `ot device`, which any agent may run in its shell.
                if let Some((_, grant)) = &devices {
                    spec.env
                        .push((ot_api::DEVICES_GRANT_ENV.into(), grant.token().into()));
                }
                Ok(spec)
            });
            // Its files are removed when the attempt's run is over.
            let crate::prompt_file::Fitted {
                spec,
                request: fitted,
                files: _prompt_files,
            } = match fitted {
                Ok(fitted) => fitted,
                Err(message) => {
                    self.settle(&started, TurnStatus::Failed, Some(&message), total_cost)
                        .await;
                    return Ok(());
                }
            };
            // The turn has started and its prompt carries them: they are sent.
            if !retried
                && let Err(err) = self
                    .store
                    .mark_chat_issue_links_sent(started.chat_id, &linked)
                    .await
            {
                tracing::warn!(turn = %started.id, error = %err, "could not mark linked issues sent");
            }

            let (tx, mut rx) = mpsc::unbounded_channel();
            // The sender stays here for the whole run: dropping it would close the agent's stdin.
            let (answers, later) = mpsc::unbounded_channel();
            // A driver that asks the app over its stdin always starts with a prelude (Claude's
            // prompt, ACP's `initialize`). One that has none for this run (a full-access agy turn
            // in its headless mode) keeps the closed stdin its CLI needs.
            let initial = driver.stdin_prelude(&fitted);
            let speaks =
                fitted.permission_prompts || (fitted.steerable && driver.duplex_for(&fitted));
            let input = (speaks && !initial.is_empty()).then(|| Input { initial, later });
            // Messages can be written only to a run with an open stdin.
            let steerable = fitted.steerable && input.is_some();
            let (steer_tx, steers) = mpsc::unbounded_channel();
            let ended = {
                // Dropping this future at the end of the block kills the child.
                let run = process::owned_by(
                    process::RunOwner::Chat(started.chat_id.to_string()),
                    process::run_steerable(&*driver, &fitted, spec, tx, input, steers),
                );
                tokio::pin!(run);
                let mut tick = tokio::time::interval(self.config.cancel_poll);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                // Sends the command output the rate limit held back.
                let mut flush = tokio::time::interval(ot_store::TOOL_OUTPUT_EVERY);
                flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        res = &mut run => break Ended::Exited(res),
                        Some(event) = rx.recv() => {
                            record_first_event(&mut first_event, began);
                            self.record(&started, event, &mut seen).await;
                        }
                        _ = tick.tick() => {
                            if self.cancel_requested(started.id).await {
                                break Ended::Cancelled;
                            }
                            self.deliver_answers(&*driver, &started, &mut seen, &answers, &mut answer_files)
                                .await;
                            self.deliver_steers(&started, &mut seen, steerable.then_some(&steer_tx), &mut answer_files)
                                .await;
                        }
                        _ = flush.tick() => self.store.flush_tool_output(),
                        () = cancel.cancelled() => break Ended::LeaseLost,
                    }
                }
            };
            // Whatever the agent said before it stopped is kept.
            while let Ok(event) = rx.try_recv() {
                record_first_event(&mut first_event, began);
                self.record(&started, event, &mut seen).await;
            }

            // A request still open now will never be answered to the agent.
            let unanswered = match ended {
                Ended::Cancelled => PermissionResolvedBy::Cancel,
                Ended::LeaseLost | Ended::Exited(_) => PermissionResolvedBy::Interrupted,
            };
            self.resolve_pending(started.id, unanswered).await;
            drop(answers);

            self.remember_pr(&started, &seen).await;
            // Both attempts' cost counts.
            if let Some((_, Some(cost))) = &seen.finished {
                total_cost = Some(total_cost.unwrap_or(0.0) + cost);
            }
            // A cancel, or a lost lease, during either attempt ends the turn: nothing is retried.
            let overflowed = matches!(ended, Ended::Exited(Ok(_)))
                && matches!(seen.finished, Some((Outcome::ContextOverflow { .. }, _)));
            if overflowed && !compacting {
                let recovery = self
                    .recover_from_overflow(
                        &chat,
                        &started,
                        &*driver,
                        &mut request,
                        Fresh {
                            // A fresh session would not be told what was steered in.
                            possible: resumed && !retried && !seen.steered,
                            retried,
                            changed: seen.changed,
                            get_chat,
                        },
                    )
                    .await;
                match recovery {
                    Recovery::Retry => {
                        retried = true;
                        resumed = false;
                        seen = Seen {
                            attendance: seen.attendance,
                            ..Seen::default()
                        };
                        continue;
                    }
                    Recovery::Stop(message) => overflow = Some(message),
                }
            }
            break ended;
        };
        // Before the turn settles, so whoever sees it settled finds the images gone.
        drop(staged);
        drop(turn_staging);
        drop(answer_files);
        // The agent is gone, and so are its browser server's tabs.
        drop(browser_grant);
        // Nor can it ask for a secret any more. One it asked for while its run ended is closed when
        // the turn settles.
        drop(turn_grant);

        let cost = total_cost;
        match ended {
            Ended::Cancelled => {
                self.settle(&started, TurnStatus::Cancelled, None, cost)
                    .await;
            }
            Ended::LeaseLost => {
                // Whoever holds the job now finds the turn settled and does nothing.
                self.settle(
                    &started,
                    TurnStatus::Interrupted,
                    Some("the job's lease was lost while this turn was running"),
                    cost,
                )
                .await;
            }
            Ended::Exited(Err(err)) => {
                let message = self.drivers.explain_added_model(
                    &chat.driver,
                    started.model.as_deref(),
                    err.to_string(),
                    true,
                );
                self.settle(&started, TurnStatus::Failed, Some(&message), cost)
                    .await;
            }
            Ended::Exited(Ok(_)) => {
                let reply = seen.result.clone();
                let (status, outcome) = match seen.finished.map(|(outcome, _)| outcome) {
                    Some(Outcome::Success) => (TurnStatus::Completed, None),
                    Some(Outcome::Error { message }) => {
                        let message = self.drivers.explain_added_model(
                            &chat.driver,
                            started.model.as_deref(),
                            message,
                            false,
                        );
                        let message = if !request.images.is_empty() && refuses_images(&message) {
                            format!(
                                "{} cannot see images. Choose a model that can, or remove the images and send again. ({message})",
                                started.model.as_deref().map_or_else(
                                    || "This model".to_owned(),
                                    |model| format!("The model {model}")
                                )
                            )
                        } else {
                            message
                        };
                        (TurnStatus::Failed, Some(message))
                    }
                    Some(Outcome::ContextOverflow { message }) => {
                        (TurnStatus::Failed, Some(overflow.take().unwrap_or(message)))
                    }
                    Some(Outcome::UsageLimited(limit)) => (
                        TurnStatus::Failed,
                        Some(format!(
                            "usage limit reached{}",
                            limit
                                .window
                                .map(|window| format!(" ({window})"))
                                .unwrap_or_default()
                        )),
                    ),
                    None => (
                        TurnStatus::Failed,
                        Some(self.drivers.explain_added_model(
                            &chat.driver,
                            started.model.as_deref(),
                            "the agent ended without a result".to_owned(),
                            true,
                        )),
                    ),
                };
                let (status, outcome) = if compacting && status == TurnStatus::Completed {
                    match self
                        .finish_compaction(
                            &started,
                            driver.capabilities().native_compact,
                            seen.compacted,
                            seen.result,
                        )
                        .await
                    {
                        Ok(()) => (status, outcome),
                        Err(message) => (TurnStatus::Failed, Some(message)),
                    }
                } else {
                    (status, outcome)
                };
                self.settle_with_reply(
                    &started,
                    status,
                    outcome.as_deref(),
                    cost,
                    reply.as_deref(),
                    seen.changed,
                )
                .await;
                if status == TurnStatus::Completed && started.seq == 1 && !compacting {
                    self.retitle(&started, reply);
                }
            }
        }
        Ok(())
    }

    /// A branch named for the turn's prompt, as the first repository's branch naming setting asks
    /// for it (OT plans f2995bf7, 01a2bf4f), when the request carries the thread's own static name
    /// ([`ResolvedWorktreeSettings::thread_branch`]). `None` when the branch was chosen (by the user
    /// or an automation), the naming is static, or nothing usable was generated in time.
    ///
    /// [`ResolvedWorktreeSettings::thread_branch`]: ot_store::domain::ResolvedWorktreeSettings::thread_branch
    async fn generated_branch(
        &self,
        turn: &ChatTurn,
        request: &WorktreeRequest,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, WorktreeError> {
        let resolved = match self
            .store
            // Only the naming is read here, which the project file never gives.
            .resolve_worktree_settings(
                Some(request.repository_id),
                ProjectWorktreeDefaults::default(),
                &self.config.worktree_defaults,
            )
            .await
        {
            Ok(resolved) => resolved,
            Err(err) => {
                tracing::warn!(%err, "could not read the worktree settings; naming the branch statically");
                return Ok(None);
            }
        };
        if request.branch != resolved.thread_branch(turn.chat_id) {
            return Ok(None);
        }
        let id = turn.chat_id.to_string();
        let Some(name) = self
            .config
            .textgen
            .branch_name(
                TextContext::new(turn.prompt.clone()),
                &resolved.settings,
                resolved.thread_branch_prefix(),
                id.get(..8).unwrap_or(&id),
            )
            .await
        else {
            return Ok(None);
        };
        // Every repository of the thread gets the branch, so the name has to fit them all.
        for one in request.repositories() {
            if let Some(primary) = primary_checkout(&self.store, one.repository_id).await?
                && !ot_git::branch_name_fits(&self.git, Path::new(&primary.path), &name, cancel)
                    .await?
            {
                return Ok(None);
            }
        }
        Ok(Some(name))
    }

    /// Name the chat from its first exchange, in the background: the turn is already settled, and
    /// a title the user set, or a generation that fails, leaves the title as it is.
    fn retitle(&self, turn: &ChatTurn, reply: Option<String>) {
        let (store, textgen) = (self.store.clone(), self.config.textgen.clone());
        let chat_id = turn.chat_id;
        let mut context = TextContext::new(turn.prompt.clone());
        if let Some(reply) = reply {
            context = context.with_details(format!("The assistant replied:\n{reply}"));
        }
        tokio::spawn(async move {
            // The project's title style, else the global one.
            let style = match store.chat_title_style(chat_id).await {
                Ok(style) => style,
                Err(err) => {
                    tracing::warn!(%err, chat = %chat_id, "could not read the title style");
                    None
                }
            }
            .or_else(|| textgen.title_style());
            let context = context.with_style(style);
            let Some(title) = textgen.generate(TextKind::Title, &context).await else {
                return;
            };
            if let Err(err) = store.set_derived_title(chat_id, &title).await {
                tracing::warn!(%err, chat = %chat_id, "could not save a generated chat title");
            }
        });
    }

    /// A turn that opened a pull request leaves it on the chat, replacing an earlier one; a turn
    /// that opened none leaves the chat's alone. Whatever the turn's outcome: a pull request it
    /// opened before failing is still open.
    async fn remember_pr(&self, turn: &ChatTurn, seen: &Seen) {
        let Some(url) = seen.pr.found() else {
            return;
        };
        if let Err(err) = self.store.set_chat_pr_url(turn.chat_id, url).await {
            tracing::warn!(%err, chat = %turn.chat_id, "could not store the chat's pull request");
        }
    }

    /// The compaction turn of the chat's session succeeded: end the session `compacted` and begin
    /// the next. A native compaction goes on under the same driver session with the CLI's summary;
    /// otherwise the turn's answer is the summary, and the next session starts fresh from it.
    async fn finish_compaction(
        &self,
        turn: &ChatTurn,
        native: bool,
        compacted: Option<Option<String>>,
        result: Option<String>,
    ) -> Result<(), String> {
        let (carry, summary) = if native {
            let Some(summary) = compacted else {
                return Err("the agent did not compact the session".to_owned());
            };
            (true, summary)
        } else {
            let summary = result.filter(|text| !text.trim().is_empty());
            if summary.is_none() {
                return Err("the agent gave no summary to continue from".to_owned());
            }
            (false, summary)
        };
        self.store
            .compact_agent_session(turn.chat_id, carry, summary.as_deref())
            .await
            .map(|_| ())
            .map_err(|err| format!("could not start the compacted session: {err}"))
    }

    /// A turn that asks for a new worktree gets it now, before the agent runs; the turn comes
    /// back with the new checkout as its target. A turn that reuses worktrees runs their setup
    /// again.
    async fn ensure_worktree(
        &self,
        turn: &ChatTurn,
        cancel: &CancellationToken,
    ) -> Result<ChatTurn, WorktreeError> {
        let mut request = match self.store.chat_turn_worktree(turn.id).await? {
            Some(request) if turn.targets.is_empty() => request,
            _ => {
                let notices = set_up_reused_worktrees(&self.store, &turn.targets, cancel).await?;
                for notice in &notices {
                    self.warn_notice(turn, notice).await;
                }
                return Ok(turn.clone());
            }
        };
        // Before the branch is named, which can take a while: it no longer runs out.
        let ready = match (&self.config.prepared, request.prepared) {
            (Some(prepared), Some(token)) => prepared.take(token),
            _ => Vec::new(),
        };
        let made = async {
            if let Some(branch) = self.generated_branch(turn, &request, cancel).await? {
                request.branch = branch;
            }
            create_turn_worktrees_from(
                &self.store,
                &self.git,
                &self.config.worktrees_root,
                &self.config.worktree_defaults,
                turn.id,
                &request,
                &ready,
                cancel,
            )
            .await
        }
        .await;
        if let Some(prepared) = &self.config.prepared {
            prepared.finish(ready);
        }
        let made = made?;
        for notice in &made.notices {
            self.warn_notice(turn, notice).await;
        }
        tracing::info!(
            turn = %turn.id,
            worktrees = made.checkouts.len(),
            first = %made.checkouts[0].path,
            "created worktrees for a turn"
        );
        self.store
            .get_chat_turn(turn.id)
            .await?
            .ok_or_else(|| WorktreeError::Failed("the turn is gone".to_owned()))
    }

    /// The run to start: the first target is the working directory and the rest extra
    /// directories, resolved from checkout ids (a chat with a thread folder runs in it, with
    /// every target an extra directory: see [`working_directories`]); the chat's session resumes when it has one.
    /// A chat forked from another (`fork_from` is the source's session) forks it on its first
    /// turn, into a session of its own; once that session has started, the turns resume it.
    async fn request(
        &self,
        chat: &Chat,
        fork_from: Option<String>,
        turn: &ChatTurn,
        seed: Option<String>,
    ) -> Result<(RunRequest, Vec<StoredAttachment>), String> {
        let mut paths = Vec::with_capacity(turn.targets.len());
        for id in &turn.targets {
            let checkout = self
                .store
                .get_checkout(*id)
                .await
                .map_err(|err| format!("could not look up target {id}: {err}"))?
                .ok_or_else(|| format!("target checkout {id} is not registered"))?;
            paths.push(PathBuf::from(checkout.path));
        }
        let (cwd, add_dirs) = working_directories(chat.thread_folder.as_deref(), paths);
        // The images the turn sent, as the stored files' paths (plan b8f7f54e); a text file goes
        // into the prompt instead, after what was typed (plan 01a27582).
        let ids: Vec<_> = turn.attachments.iter().map(|image| image.id).collect();
        let stored = self
            .store
            .get_attachments(&ids)
            .await
            .map_err(|err| format!("could not look up the attached files: {err}"))?;
        // A driver that takes no picture is given each image as any other file, by path.
        let takes_images = self
            .drivers
            .get(&chat.driver)
            .is_some_and(|driver| driver.capabilities().images);
        let mut images = Vec::new();
        let mut blocks = Vec::new();
        let mut files = Vec::new();
        for item in stored {
            if item.attachment.mime.is_image() && takes_images {
                images.push(PathBuf::from(item.path));
                continue;
            }
            // Any other file, and text too long to inline, is staged for the agent to open.
            if item.attachment.mime != AttachmentMime::Text
                || item.attachment.byte_size > CONTEXT_TEXT_MAX_BYTES as u64
            {
                files.push(item);
                continue;
            }
            let name = item.attachment.file_name;
            let bytes = tokio::fs::read(&item.path)
                .await
                .map_err(|err| format!("could not read the attached file {name}: {err}"))?;
            let body = String::from_utf8(bytes)
                .map_err(|_| format!("the attached file {name} is not valid UTF-8 text"))?;
            blocks.push(text_attachment_block(&name, &body));
        }
        let prompt = with_text_attachments(&turn.prompt, &blocks);
        // The first turn opens the CLI's session under the chat's own id. A later turn with no
        // resume id (the first was interrupted before the CLI reported one) starts afresh under a
        // new id: the CLI may already hold a session for the chat id and refuses to reuse it.
        let session = match (&chat.resume_session_id, fork_from) {
            (Some(id), _) => Session::Resume(id.clone()),
            (None, Some(from)) => Session::Fork {
                from,
                new: uuid::Uuid::now_v7(),
            },
            (None, None) if turn.seq == 1 => Session::New(chat.id.as_uuid()),
            (None, None) => Session::New(uuid::Uuid::now_v7()),
        };
        let request = RunRequest {
            prompt,
            session,
            model: turn.model.clone(),
            permission: PermissionMode::from(turn.access),
            effort: turn.effort.clone(),
            append_system_prompt: join_system_prompts(
                self.subject_prompt(turn).await,
                seed.map(|summary| seeded_system_prompt(&summary)),
            ),
            cwd,
            add_dirs,
            partial: true,
            // Set by the caller, once the driver is known.
            permission_prompts: false,
            // Set by the caller, once the driver is known.
            steerable: false,
            // Set by the caller, from the turn's repository.
            mcp: None,
            // Set by the caller, from the turn, once the driver is known.
            allowed_commands: Vec::new(),
            // Set by the caller, from the turn's repository, once the driver is known.
            hidden_skills: Vec::new(),
            no_tools: false,
            images,
            list_commands: true,
        };
        Ok((request, files))
    }

    /// The history block a fresh session is told (plan 95d8cd91): the thread's first turn and its
    /// newest ones before `turn`, within the budget the model's window and the new `prompt` leave.
    /// None when there is nothing to carry or no room, and when the thread cannot be read: the
    /// turn then runs without it.
    async fn handoff_history(
        &self,
        chat: &Chat,
        turn: &ChatTurn,
        capabilities: &ot_store::domain::DriverCapabilities,
        prompt: &str,
        get_chat: bool,
        smaller: bool,
    ) -> Option<String> {
        let newest = match self
            .store
            .page_chat_turns(chat.id, Some(turn.seq), ot_api::CHAT_TURNS_MAX)
            .await
        {
            Ok(page) => page,
            Err(err) => {
                tracing::warn!(turn = %turn.id, %err, "could not read the thread for a handoff");
                return None;
            }
        };
        let mut turns = Vec::new();
        if newest.earlier.is_some() {
            // The window starts after the first turn: the original request is read on its own.
            match self.store.page_chat_turns(chat.id, Some(2), 1).await {
                Ok(first) => turns.extend(first.turns),
                Err(err) => {
                    tracing::warn!(turn = %turn.id, %err, "could not read the first turn");
                }
            }
        }
        turns.extend(newest.turns);
        // What Edit from here hid is in no page, and is not "left out" of this record either.
        let rewound = self
            .store
            .rewound_turn_seqs(chat.id)
            .await
            .unwrap_or_default();
        // An edited thread must not bring back what a `/clear` before the edit dropped.
        let sessions = self.store.agent_sessions(chat.id).await.unwrap_or_default();
        if let Some(floor) = cleared_before_edit(&sessions) {
            turns.retain(|(turn, _)| turn.seq > floor);
        }
        let turns: Vec<ot_api::ChatTurnEvents> = turns
            .into_iter()
            .map(|(turn, events)| ot_api::ChatTurnEvents { turn, events })
            .collect();
        let window = turn
            .model
            .as_ref()
            .or(chat.model.as_ref())
            .and_then(|id| capabilities.models.iter().find(|model| &model.id == id))
            .and_then(|model| model.context_window);
        crate::handoff::build(&crate::handoff::Input {
            chat_id: chat.id,
            turns: &turns,
            prompt,
            context_window: window,
            get_chat,
            rewound: &rewound,
            smaller,
        })
    }

    /// A run overflowed the model's context window. When a fresh session can help (`fresh.possible`:
    /// the run continued a session, and this is its first overflow), end the open session as
    /// `contextFull` and begin one. Then, if the run had changed nothing, point `request` at the
    /// fresh session with a smaller handoff history and say to run it again; otherwise say why the
    /// prompt was not sent again, leaving the fresh session for the user's next message.
    async fn recover_from_overflow(
        &self,
        chat: &Chat,
        turn: &ChatTurn,
        driver: &dyn AgentDriver,
        request: &mut RunRequest,
        fresh: Fresh,
    ) -> Recovery {
        if !fresh.possible {
            return Recovery::Stop(if fresh.retried {
                "The context was full again in a fresh session, so this was not tried a third time. The message may be too large for the model's context window.".to_owned()
            } else {
                "The message and what came with it do not fit the model's context window."
                    .to_owned()
            });
        }
        let history = if fresh.changed {
            None
        } else {
            self.handoff_history(
                chat,
                turn,
                &self
                    .drivers
                    .capabilities_of(&chat.driver)
                    .unwrap_or_else(|| driver.capabilities()),
                &request.prompt,
                fresh.get_chat,
                true,
            )
            .await
        };
        let retry = !fresh.changed && history.is_some();
        let started = self
            .store
            .start_session_after_overflow(chat.id, retry.then_some(turn.seq))
            .await;
        if let Err(err) = started {
            return Recovery::Stop(format!(
                "The context was full, and a fresh session could not be started: {err}"
            ));
        }
        match history {
            Some(history) if retry => {
                request.session = Session::New(uuid::Uuid::now_v7());
                request.append_system_prompt =
                    join_system_prompts(request.append_system_prompt.take(), Some(history));
                Recovery::Retry
            }
            _ if fresh.changed => Recovery::Stop(
                "The context was full after the agent had already changed something, so the message was not sent again. A fresh session is ready with the thread's history: send your message again to continue in it.".to_owned(),
            ),
            _ => Recovery::Stop(
                "The context was full, and no history could be carried over. A fresh session is ready: send your message again.".to_owned(),
            ),
        }
    }

    /// Put the chat's unsent linked issues, each read afresh, ahead of the prompt the driver
    /// receives (the stored turn keeps the prompt as typed). Returns the links it sent.
    async fn linked_issues(
        &self,
        turn: &ChatTurn,
        request: &mut RunRequest,
    ) -> Vec<(ot_store::domain::RepositoryId, String)> {
        let links = match self.store.unsent_chat_issue_links(turn.chat_id).await {
            Ok(links) => links,
            Err(err) => {
                tracing::warn!(turn = %turn.id, error = %err, "could not read the linked issues");
                return Vec::new();
            }
        };
        let mut blocks = Vec::with_capacity(links.len());
        for link in &links {
            let read = self.issues.read(link.repository_id, &link.key).await;
            blocks.push(linked_issue_block(link, &read));
        }
        request.prompt = with_linked_issues(&blocks, &request.prompt);
        links
            .into_iter()
            .map(|link| (link.repository_id, link.key))
            .collect()
    }

    /// What the turn is about, told to the agent: the plan and, on a task screen, the task, read
    /// now (the turn may have waited in the queue). A plan or task that is gone is left out, and a
    /// task of another plan counts as gone; none for a turn with no subject.
    async fn subject_prompt(&self, turn: &ChatTurn) -> Option<String> {
        let subject = turn.subject?;
        let plan = match self.store.get_plan(subject.plan_id).await {
            Ok(Some(plan)) => plan,
            Ok(None) => return None,
            Err(err) => {
                tracing::warn!(%err, turn = %turn.id, "could not read the turn's plan");
                return None;
            }
        };
        let task = match subject.task_id {
            Some(task_id) => match self.store.list_tasks(plan.id).await {
                Ok(tasks) => tasks
                    .iter()
                    .position(|task| task.id == task_id)
                    .map(|index| SubjectTask {
                        position: index + 1,
                        total: tasks.len(),
                        id: task_id,
                        title: tasks[index].title.clone(),
                    }),
                Err(err) => {
                    tracing::warn!(%err, turn = %turn.id, "could not read the turn's tasks");
                    None
                }
            },
            None => None,
        };
        // A chat bound to the very task it is about was handed it by another agent (`delegate_task`).
        if let Some(task) = &task {
            match self.store.chat_task(turn.chat_id).await {
                Ok(Some(bound)) if bound == task.id => {
                    return Some(crate::brief::delegated_system_prompt(
                        &plan.title,
                        plan.id,
                        &task.title,
                        task.id,
                    ));
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(%err, turn = %turn.id, "could not read the chat's bound task");
                }
            }
        }
        Some(subject_system_prompt(plan.id, &plan.title, task.as_ref()))
    }

    /// The toolsets the built-in `ot-mcp` serves `chat` in this turn (plan 01a28f12).
    async fn mcp_toolsets(&self, turn: &ChatTurn, chat: &Chat) -> McpToolsets {
        match self.store.chat_mcp_toolsets(chat).await {
            Ok(toolsets) => toolsets,
            Err(err) => {
                // Never wider than it should be: a delegated chat falls back to the core.
                tracing::warn!(%err, turn = %turn.id, "could not read the chat's MCP toolsets");
                if chat.parent_chat_id.is_some() {
                    McpToolsets::none()
                } else {
                    McpToolsets::all()
                }
            }
        }
    }

    /// How this turn's agent reaches devices, and its grant: only when the user lets agents use them
    /// at all, and this thread's.
    async fn devices(&self, turn: &ChatTurn, chat: &Chat) -> Option<(&DevicesMcp, DeviceGrant)> {
        if !chat.devices {
            return None;
        }
        let allowed = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::DevicesAgentsAllowed)
            .await;
        match allowed {
            Ok(Some(serde_json::Value::Bool(true))) => self.config.mcp.devices_for_chat(chat.id),
            Ok(_) => None,
            Err(err) => {
                tracing::warn!(%err, turn = %turn.id, "could not read whether agents may use devices");
                None
            }
        }
    }

    /// The MCP servers the turn gets (OT plan c95247a4): its first target's repository's set, or
    /// the global set when the target is not a registered repository's. A server that cannot be
    /// set up is left out with a warning in the chat; the turn goes on. The browser server is added
    /// when the chat has the browser on, and only then. `devices` is the devices server, when it may.
    ///
    /// The built-in `ot-mcp` serves the chat's toolsets (plan 01a28f12): every set in a thread or
    /// an automation run's chat, the core only in a delegated chat unless its parent gave it more.
    async fn mcp(
        &self,
        turn: &ChatTurn,
        chat: &Chat,
        repository_id: Option<RepositoryId>,
        browser_grant: &mut Option<ot_agents::browser_grant::BrowserGrant>,
        devices: Option<ot_api::domain::McpInstance>,
    ) -> PreparedMcp {
        let browser = chat.browser;
        let toolsets = self.mcp_toolsets(turn, chat).await;
        let instances = match self.store.resolve_effective_mcp(repository_id).await {
            Ok(mut instances) => {
                // A turn about a plan is told to use the OpenThrottle tools, so it gets the
                // built-in server even when the user turned it off for this repository.
                if turn.subject.is_some() && !instances.iter().any(|instance| instance.builtin) {
                    match self.store.list_mcp_instances().await {
                        Ok(all) => instances.extend(
                            all.into_iter()
                                .map(|(instance, _)| instance)
                                .filter(|instance| instance.builtin),
                        ),
                        Err(err) => {
                            tracing::warn!(%err, turn = %turn.id, "could not read the built-in MCP server");
                        }
                    }
                }
                if browser {
                    // Without a grant (no randomness) the agent still has the browser; only its
                    // tabs go unreported.
                    match self.config.mcp.browser_instance_for_chat(turn.chat_id) {
                        Some((instance, grant)) => {
                            instances.push(instance);
                            *browser_grant = Some(grant);
                        }
                        None => instances.extend(self.config.mcp.browser_instance()),
                    }
                }
                instances.extend(devices);
                instances
            }
            Err(err) => {
                tracing::warn!(%err, turn = %turn.id, "could not resolve the turn's MCP servers");
                self.warn(turn, &format!("MCP servers could not be resolved: {err}"))
                    .await;
                return PreparedMcp::default();
            }
        };
        let prepared = self.config.mcp.prepare_with(&instances, toolsets).await;
        if !prepared.resolution.skipped.is_empty() {
            // One event with every server; the app groups it and shows it once per change.
            self.append_event(
                turn,
                ChatAgentEvent::McpSkipped {
                    servers: prepared.resolution.skipped.clone(),
                    repository_id,
                },
            )
            .await;
        }
        prepared
    }

    /// The repository of the turn's first target, or `None` when it has none or the target is not
    /// a registered repository's.
    async fn turn_repository(&self, turn: &ChatTurn) -> Option<RepositoryId> {
        match turn.targets.first() {
            Some(id) => match self.store.get_checkout(*id).await {
                Ok(checkout) => checkout.map(|checkout| checkout.repository_id),
                Err(err) => {
                    tracing::warn!(%err, turn = %turn.id, "could not read the turn's checkout");
                    None
                }
            },
            None => None,
        }
    }

    /// The skills the turn hides (OT plan 01a23a7f): hidden globally and not shown by its
    /// repository, or hidden by it. A driver that cannot hide skills gets none, and the chat is
    /// warned that they may load.
    async fn hidden_skills(
        &self,
        turn: &ChatTurn,
        repository_id: Option<RepositoryId>,
        capabilities: DriverCapabilities,
    ) -> Vec<String> {
        let hidden = match self.store.resolve_hidden_skills(repository_id).await {
            Ok(hidden) => hidden,
            Err(err) => {
                tracing::warn!(%err, turn = %turn.id, "could not resolve the turn's hidden skills");
                self.warn(turn, &format!("Hidden skills could not be resolved: {err}"))
                    .await;
                return Vec::new();
            }
        };
        if hidden.is_empty() {
            return Vec::new();
        }
        if !capabilities.hide_skills {
            self.warn(
                turn,
                &unhideable_skills_warning(&capabilities.name, &hidden),
            )
            .await;
            return Vec::new();
        }
        hidden
            .into_iter()
            .map(|skill| skill.name.to_string())
            .collect()
    }

    /// Store a warning in the turn's chat events.
    async fn warn(&self, turn: &ChatTurn, message: &str) {
        self.warn_with(turn, message, None).await;
    }

    /// [`Self::warn`] for a worktree notice, which may name a repository whose create command was
    /// not approved.
    async fn warn_notice(&self, turn: &ChatTurn, notice: &crate::worktrees::Notice) {
        self.warn_with(turn, &notice.text, notice.unapproved_create)
            .await;
    }

    async fn warn_with(
        &self,
        turn: &ChatTurn,
        message: &str,
        unapproved_create: Option<ot_store::domain::RepositoryId>,
    ) {
        let event = ChatAgentEvent::Warning {
            message: message.to_owned(),
            unapproved_create,
        };
        self.append_event(turn, event).await;
    }

    async fn append_event(&self, turn: &ChatTurn, event: ChatAgentEvent) {
        match serde_json::to_value(&event) {
            Ok(payload) => {
                if let Err(err) = self
                    .store
                    .append_chat_event(turn.chat_id, Some(turn.id), event.kind(), &payload)
                    .await
                {
                    tracing::warn!(%err, chat = %turn.chat_id, "could not store a notice");
                }
            }
            Err(err) => tracing::error!(%err, "could not encode a notice"),
        }
    }

    /// Deltas go live only; each complete event is stored, then published by the store.
    async fn record(&self, turn: &ChatTurn, event: AgentEvent, seen: &mut Seen) {
        let scrubber = self.store.chat_scrubber(turn.chat_id);
        let event = match &scrubber {
            Some(scrubber) => scrub_event(event, scrubber),
            None => event,
        };
        let stored = match event {
            AgentEvent::SubagentStarted {
                id,
                parent,
                title,
                prompt,
                ..
            } => {
                self.native_started(turn, seen, id, parent, title, prompt)
                    .await;
                return;
            }
            AgentEvent::Subagent { id, event } => {
                self.native_step(seen, &id, *event).await;
                return;
            }
            AgentEvent::SubagentEnded { id, outcome } => {
                self.native_ended(seen, &id, &outcome).await;
                return;
            }
            // The store moves the message off the queue and into this turn's history.
            AgentEvent::Steered { id, taken } => {
                let Ok(queued) = id.parse::<ChatTurnId>() else {
                    return;
                };
                if taken {
                    match self.store.take_steer(queued, turn.id).await {
                        Ok(true) => seen.steered = true,
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!(%err, turn = %turn.id, "could not record a steered message");
                        }
                    }
                } else if let Err(err) = self.store.release_steer(queued).await {
                    tracing::warn!(%err, turn = %turn.id, "could not requeue a refused message");
                }
                return;
            }
            AgentEvent::TextDelta(text) => {
                self.store.publish_delta(turn.chat_id, turn.id, &text);
                return;
            }
            AgentEvent::ToolOutput { id, output } => {
                self.store.publish_tool_output(LiveOutput {
                    chat_id: turn.chat_id,
                    turn_id: turn.id,
                    call_id: id,
                    output,
                });
                return;
            }
            AgentEvent::Other { kind, .. } => {
                tracing::debug!(kind, "agent event not shown in chat");
                return;
            }
            // The store persists it and appends and publishes the chat event itself; the
            // answer is picked up by `deliver_answers`.
            AgentEvent::PermissionRequested {
                request_id,
                tool,
                input,
                description,
                blocked_path,
                tool_use_id,
            } => {
                // A request from a subagent reaches this thread, labelled with the subagent.
                let description = match tool_use_id
                    .as_ref()
                    .and_then(|call| seen.call_owner.get(call))
                    .and_then(|owner| seen.subagents.get(owner))
                {
                    Some(thread) => Some(match description {
                        Some(text) => format!("Subagent \u{201c}{}\u{201d}: {text}", thread.title),
                        None => format!(
                            "Subagent \u{201c}{}\u{201d} asks to run {tool}",
                            thread.title
                        ),
                    }),
                    None => description,
                };
                match self
                    .store
                    .record_permission_request(
                        turn.id,
                        &request_id,
                        &tool,
                        &input,
                        description.as_deref(),
                        blocked_path.as_deref(),
                    )
                    .await
                {
                    Ok(request) => {
                        // A saved rule may have answered it already: then nothing waits.
                        if request.answer.is_none() {
                            self.goal_waits(turn, "the agent is waiting for a permission")
                                .await;
                        }
                        seen.waiting.push(Waiting {
                            input: scrubber.is_some().then_some(input),
                            ..seen.attendance.waiting(request_id)
                        });
                    }
                    Err(err) => {
                        tracing::warn!(%err, turn = %turn.id, request_id, "could not record a permission request");
                        seen.unrecorded.push(request_id);
                    }
                }
                return;
            }
            // A question waits for the user's answer exactly as a permission request does.
            AgentEvent::QuestionAsked {
                request_id,
                questions,
                input,
                ..
            } => {
                match self
                    .store
                    .record_question(turn.id, &request_id, &questions, &input)
                    .await
                {
                    Ok(_) => {
                        self.goal_waits(turn, "the agent asked a question").await;
                        seen.waiting.push(seen.attendance.waiting(request_id));
                    }
                    Err(err) => {
                        tracing::warn!(%err, turn = %turn.id, request_id, "could not record a question");
                        seen.unrecorded.push(request_id);
                    }
                }
                return;
            }
            // Kept for the composer's `/` menu, not part of the transcript.
            AgentEvent::Commands(commands) => {
                if let Some(checkout_id) = turn.targets.first()
                    && let Err(err) = self
                        .store
                        .save_agent_commands(turn.chat_id, *checkout_id, &commands)
                        .await
                {
                    tracing::warn!(%err, chat = %turn.chat_id, "could not save the agent's commands");
                }
                return;
            }
            AgentEvent::Text(text) => {
                seen.result = Some(text.clone());
                ChatAgentEvent::Text { text }
            }
            AgentEvent::Thinking(text) => ChatAgentEvent::Thinking { text },
            AgentEvent::ToolCall { id, name, input } => {
                seen.changed |= !is_read_only_tool(&name);
                ChatAgentEvent::ToolCall { id, name, input }
            }
            AgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => ChatAgentEvent::ToolResult {
                id,
                output,
                is_error,
            },
            AgentEvent::PermissionDenied { tool, message } => {
                ChatAgentEvent::PermissionDenied { tool, message }
            }
            AgentEvent::Compacted {
                summary,
                pre_tokens,
                post_tokens,
            } => {
                seen.compacted = Some(summary.clone());
                ChatAgentEvent::Compacted {
                    summary,
                    pre_tokens,
                    post_tokens,
                }
            }
            AgentEvent::SessionStarted { session_id, model } => {
                if let Err(err) = self
                    .store
                    .set_chat_resume_session(turn.chat_id, &session_id)
                    .await
                {
                    tracing::warn!(%err, chat = %turn.chat_id, "could not store the session id");
                }
                ChatAgentEvent::SessionStarted { session_id, model }
            }
            AgentEvent::Finished {
                outcome,
                result,
                cost_usd,
                turns,
                usage,
                last_call_usage,
                context_window,
            } => {
                let shown = match &outcome {
                    Outcome::Success => ChatRunOutcome::Success,
                    Outcome::Error { message } => ChatRunOutcome::Error {
                        message: message.clone(),
                    },
                    Outcome::UsageLimited(limit) => ChatRunOutcome::UsageLimited {
                        window: limit.window.clone(),
                        resets_at: limit.resets_at,
                    },
                    Outcome::ContextOverflow { message } => ChatRunOutcome::ContextOverflow {
                        message: message.clone(),
                    },
                };
                seen.finished = Some((outcome, cost_usd));
                if result
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty())
                {
                    seen.result.clone_from(&result);
                }
                ChatAgentEvent::Finished {
                    outcome: shown,
                    result,
                    cost_usd,
                    turns,
                    usage,
                    last_call_usage,
                    context_window,
                }
            }
        };
        seen.pr.observe(&stored);
        match serde_json::to_value(&stored) {
            Ok(payload) => {
                if let Err(err) = self
                    .store
                    .append_chat_event(turn.chat_id, Some(turn.id), stored.kind(), &payload)
                    .await
                {
                    tracing::warn!(%err, chat = %turn.chat_id, "could not store a chat event");
                }
            }
            Err(err) => tracing::error!(%err, "could not encode a chat event"),
        }
    }

    /// A subagent of the agent's own began: its read-only thread, and its card where the agent
    /// that started it (the run's, or a subagent's) shows its turn.
    async fn native_started(
        &self,
        turn: &ChatTurn,
        seen: &mut Seen,
        id: String,
        parent: Option<String>,
        title: String,
        prompt: Option<String>,
    ) {
        if seen.subagents.contains_key(&id) {
            return;
        }
        let (card_chat, card_turn) = match parent.as_ref().and_then(|p| seen.subagents.get(p)) {
            Some(thread) => (thread.chat, thread.turn),
            None => (turn.chat_id, turn.id),
        };
        let title = if title.trim().is_empty() {
            "Subagent".to_owned()
        } else {
            title
        };
        let prompt = prompt.unwrap_or_else(|| title.clone());
        let (chat, child_turn) = match self
            .store
            .create_native_subagent(card_chat, &title, &prompt)
            .await
        {
            Ok(created) => created,
            Err(err) => {
                tracing::warn!(%err, chat = %card_chat, "could not store a subagent's thread");
                return;
            }
        };
        let started = SubagentStarted {
            child_chat_id: chat.id,
            title: title.clone(),
        };
        self.append_subagent_event(card_chat, card_turn, SUBAGENT_STARTED_EVENT, &started)
            .await;
        seen.subagents.insert(
            id,
            NativeThread {
                chat: chat.id,
                turn: child_turn.id,
                card_chat,
                card_turn,
                title,
                steps: 0,
                ended: false,
            },
        );
    }

    /// One step of a subagent, in its own thread.
    async fn native_step(&self, seen: &mut Seen, id: &str, event: AgentEvent) {
        let Some(thread) = seen.subagents.get_mut(id).filter(|t| !t.ended) else {
            tracing::debug!(subagent = id, "a step of a subagent that is not open");
            return;
        };
        let stored = match event {
            AgentEvent::ToolOutput { id: call, output } => {
                self.store.publish_tool_output(LiveOutput {
                    chat_id: thread.chat,
                    turn_id: thread.turn,
                    call_id: call,
                    output,
                });
                return;
            }
            AgentEvent::Text(text) => ChatAgentEvent::Text { text },
            AgentEvent::Thinking(text) => ChatAgentEvent::Thinking { text },
            AgentEvent::ToolCall {
                id: call,
                name,
                input,
            } => {
                thread.steps += 1;
                seen.call_owner.insert(call.clone(), id.to_owned());
                ChatAgentEvent::ToolCall {
                    id: call,
                    name,
                    input,
                }
            }
            AgentEvent::ToolResult {
                id: call,
                output,
                is_error,
            } => ChatAgentEvent::ToolResult {
                id: call,
                output,
                is_error,
            },
            _ => return,
        };
        match serde_json::to_value(&stored) {
            Ok(payload) => {
                if let Err(err) = self
                    .store
                    .append_chat_event(thread.chat, Some(thread.turn), stored.kind(), &payload)
                    .await
                {
                    tracing::warn!(%err, chat = %thread.chat, "could not store a subagent's step");
                }
            }
            Err(err) => tracing::error!(%err, "could not encode a subagent's step"),
        }
    }

    /// A subagent ended on its own.
    async fn native_ended(&self, seen: &mut Seen, id: &str, outcome: &SubagentOutcome) {
        let Some(thread) = seen.subagents.get_mut(id).filter(|t| !t.ended) else {
            return;
        };
        thread.ended = true;
        let (status, state, message) = match outcome {
            SubagentOutcome::Completed => (TurnStatus::Completed, ChildState::Completed, None),
            SubagentOutcome::Failed { message } => (
                TurnStatus::Failed,
                ChildState::Failed,
                Some(
                    message
                        .clone()
                        .unwrap_or_else(|| "the subagent failed".to_owned()),
                ),
            ),
            SubagentOutcome::Stopped => (TurnStatus::Cancelled, ChildState::Cancelled, None),
        };
        self.close_native(
            thread.turn,
            thread.card_chat,
            thread.card_turn,
            thread.chat,
            status,
            state,
            message.as_deref(),
            thread.steps,
        )
        .await;
    }

    /// Settle a subagent's turn and tell the transcript that holds its card.
    #[allow(clippy::too_many_arguments)]
    async fn close_native(
        &self,
        turn: ChatTurnId,
        card_chat: ChatId,
        card_turn: ChatTurnId,
        chat: ChatId,
        status: TurnStatus,
        state: ChildState,
        outcome: Option<&str>,
        steps: u32,
    ) {
        if let Err(err) = self
            .store
            .finish_chat_turn(turn, status, outcome, None)
            .await
        {
            tracing::warn!(%err, %chat, "could not settle a subagent's turn");
        }
        let ended = SubagentEnded {
            child_chat_id: chat,
            state,
            steps,
        };
        self.append_subagent_event(card_chat, card_turn, SUBAGENT_ENDED_EVENT, &ended)
            .await;
    }

    async fn append_subagent_event<T: serde::Serialize>(
        &self,
        chat: ChatId,
        turn: ChatTurnId,
        kind: &str,
        payload: &T,
    ) {
        match serde_json::to_value(payload) {
            Ok(payload) => {
                if let Err(err) = self
                    .store
                    .append_chat_event(chat, Some(turn), kind, &payload)
                    .await
                {
                    tracing::warn!(%err, %chat, kind, "could not store a subagent's card");
                }
            }
            Err(err) => tracing::error!(%err, "could not encode a subagent's card"),
        }
    }

    /// The agent's turn ends, so its subagents do too, deepest first: one that never reported its
    /// end completed with a clean turn, and was otherwise interrupted or stopped with it.
    async fn end_native_subagents(&self, turn: &ChatTurn, status: TurnStatus) {
        let open = match self.store.open_native_subagent_turns(turn.chat_id).await {
            Ok(open) => open,
            Err(err) => {
                tracing::warn!(%err, chat = %turn.chat_id, "could not read a turn's subagents");
                return;
            }
        };
        let (child_status, state) = match status {
            TurnStatus::Completed => (TurnStatus::Completed, ChildState::Completed),
            TurnStatus::Cancelled => (TurnStatus::Cancelled, ChildState::Cancelled),
            _ => (TurnStatus::Interrupted, ChildState::Failed),
        };
        for child_turn in open {
            let chat = match self.store.get_chat(child_turn.chat_id).await {
                Ok(Some(chat)) => chat,
                _ => continue,
            };
            let Some(card_chat) = chat.parent_chat_id else {
                continue;
            };
            let card_turn = if card_chat == turn.chat_id {
                turn.id
            } else {
                // A subagent's thread has one turn, which may have ended before this one's.
                match self.store.list_chat_turns(card_chat).await {
                    Ok(turns) => turns.last().map_or(turn.id, |card| card.id),
                    Err(err) => {
                        tracing::warn!(%err, chat = %card_chat, "could not read a subagent's turn");
                        turn.id
                    }
                }
            };
            let steps = self
                .store
                .chat_events_after(chat.id, 0, 100_000)
                .await
                .map(|events| {
                    u32::try_from(events.iter().filter(|e| e.kind == "toolCall").count())
                        .unwrap_or(u32::MAX)
                })
                .unwrap_or_default();
            self.close_native(
                child_turn.id,
                card_chat,
                card_turn,
                chat.id,
                child_status,
                state,
                (child_status == TurnStatus::Interrupted)
                    .then_some("the agent's turn ended before it did"),
                steps,
            )
            .await;
        }
    }

    /// Refuse a request nobody answered in time. `None` leaves it waiting: the user's own answer
    /// came first and is read on the next poll, or the refusal could not be stored.
    async fn refuse_unanswered(
        &self,
        turn: &ChatTurn,
        request: &PermissionRequest,
    ) -> Option<PermissionRequest> {
        let message = if request.is_question() {
            UNANSWERED_QUESTION
        } else {
            UNANSWERED_REQUEST
        };
        let answer = PermissionAnswer::Deny {
            message: Some(message.to_owned()),
        };
        match self
            .store
            .answer_permission_request(
                turn.id,
                &request.request_id,
                answer,
                PermissionResolvedBy::Unanswered,
            )
            .await
        {
            Ok(refused) => Some(refused),
            Err(StoreError::Refused(Refusal::PermissionAlreadyAnswered { .. })) => None,
            Err(err) => {
                tracing::warn!(%err, turn = %turn.id, "could not refuse an unanswered request");
                None
            }
        }
    }

    /// Send the agent the answer to every waiting request (tool prompt or question) that has one, and a refusal for each
    /// request that could not be recorded. In an automation turn, one that waited too long is refused here.
    async fn deliver_answers(
        &self,
        driver: &dyn AgentDriver,
        turn: &ChatTurn,
        seen: &mut Seen,
        answers_tx: &mpsc::UnboundedSender<String>,
        answer_files: &mut Option<turn_files::TurnFiles>,
    ) {
        let send = |request_id: &str, decision: &PermissionDecision| match driver
            .permission_response(request_id, decision)
        {
            Some(line) => {
                if answers_tx.send(line).is_err() {
                    tracing::debug!(request_id, "the agent's input is closed");
                }
            }
            None => tracing::warn!(request_id, "the driver cannot answer permission requests"),
        };
        for request_id in std::mem::take(&mut seen.unrecorded) {
            send(
                &request_id,
                &PermissionDecision::Deny {
                    message: Some("the permission request could not be recorded".to_owned()),
                },
            );
        }
        let mut still_waiting = Vec::with_capacity(seen.waiting.len());
        for waiting in std::mem::take(&mut seen.waiting) {
            let mut found = self
                .store
                .get_permission_request(turn.id, &waiting.request_id)
                .await;
            if let Ok(Some(request)) = &found {
                if request.decided_by == Some(PermissionResolvedBy::User) {
                    seen.attendance.user_answered();
                } else if request.answer.is_none()
                    && seen.attendance.expired(&waiting)
                    && let Some(refused) = self.refuse_unanswered(turn, request).await
                {
                    seen.attendance.absent = true;
                    found = Ok(Some(refused));
                }
            }
            let request_id = waiting.request_id.clone();
            match found {
                Ok(Some(request)) => match request.answer {
                    // An answered question goes back with its answers; a driver that cannot carry
                    // them is told no answer came rather than left waiting.
                    Some(PermissionAnswer::Allow) if request.is_question() => {
                        let mut answers = request.answers.unwrap_or_default();
                        if let Some(files) = &request.files {
                            self.add_answer_files(turn, &mut answers, files, answer_files)
                                .await;
                        }
                        match driver.question_response(&request_id, &request.input, &answers) {
                            Some(line) => {
                                if answers_tx.send(line).is_err() {
                                    tracing::debug!(request_id, "the agent's input is closed");
                                }
                            }
                            None => send(
                                &request_id,
                                &PermissionDecision::Deny {
                                    message: Some(
                                        "the host cannot pass answers to this agent".to_owned(),
                                    ),
                                },
                            ),
                        }
                    }
                    Some(PermissionAnswer::Allow) => send(
                        &request_id,
                        &PermissionDecision::Allow {
                            input: waiting.input.unwrap_or(request.input),
                        },
                    ),
                    Some(PermissionAnswer::Deny { message }) => {
                        send(&request_id, &PermissionDecision::Deny { message });
                    }
                    None => still_waiting.push(waiting),
                },
                Ok(None) => tracing::warn!(request_id, "a permission request vanished"),
                Err(err) => {
                    tracing::warn!(%err, request_id, "could not read a permission request");
                    still_waiting.push(waiting);
                }
            }
        }
        seen.waiting = still_waiting;
    }

    /// Hand the run each message marked for this turn (`chat.steer`), once. A run that cannot
    /// take them puts them back in the queue.
    async fn deliver_steers(
        &self,
        turn: &ChatTurn,
        seen: &mut Seen,
        steers: Option<&mpsc::UnboundedSender<Steer>>,
        folder: &mut Option<turn_files::TurnFiles>,
    ) {
        let pending = match self.store.pending_steers(turn.id).await {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, turn = %turn.id, "could not read the messages to steer");
                return;
            }
        };
        for queued in pending {
            let Some(steers) = steers else {
                self.warn(turn, "This run takes no messages: it stays queued")
                    .await;
                if let Err(err) = self.store.release_steer(queued.id).await {
                    tracing::warn!(%err, turn = %queued.id, "could not requeue a message");
                }
                continue;
            };
            if !seen.sent_steers.insert(queued.id) {
                continue;
            }
            let text = match self.steered_text(&queued, folder).await {
                Ok(text) => text,
                Err(message) => {
                    self.warn(turn, &format!("{message}: the message stays queued"))
                        .await;
                    if let Err(err) = self.store.release_steer(queued.id).await {
                        tracing::warn!(%err, turn = %queued.id, "could not requeue a message");
                    }
                    continue;
                }
            };
            // The run ending is what drops the receiver; settling the turn requeues the message.
            let _ = steers.send(Steer {
                id: queued.id.to_string(),
                text,
            });
        }
    }

    /// A steered message as the agent reads it: its words, then its files as an answer's are
    /// (small text inlined, everything else a path to a copy kept until the run ends).
    async fn steered_text(
        &self,
        queued: &ChatTurn,
        folder: &mut Option<turn_files::TurnFiles>,
    ) -> Result<String, String> {
        if queued.attachments.is_empty() {
            return Ok(queued.prompt.clone());
        }
        let ids: Vec<_> = queued.attachments.iter().map(|file| file.id).collect();
        let stored = self
            .store
            .get_attachments(&ids)
            .await
            .map_err(|err| format!("could not look up the attached files: {err}"))?;
        if folder.is_none() {
            *folder = Some(
                turn_files::TurnFiles::for_answers()
                    .map_err(|err| format!("could not stage the attached files: {err}"))?,
            );
        }
        let Some(folder) = folder.as_mut() else {
            return Err("there is no folder to stage the attached files in".to_owned());
        };
        folder.answer_with(&queued.prompt, &stored)
    }

    /// Add to each answer what its files are for the agent. One that cannot be staged is said so
    /// in its place, so the agent is never left thinking no file came.
    async fn add_answer_files(
        &self,
        turn: &ChatTurn,
        answers: &mut QuestionAnswers,
        files: &QuestionFiles,
        folder: &mut Option<turn_files::TurnFiles>,
    ) {
        for (question, files) in files {
            let answer = answers.entry(question.clone()).or_default();
            let ids: Vec<_> = files.iter().map(|file| file.id).collect();
            let added = match (self.store.get_attachments(&ids).await, folder.as_mut()) {
                (Ok(stored), Some(folder)) => folder.answer_with(answer, &stored),
                (Ok(_), None) => Err("there is no folder to stage them in".to_owned()),
                (Err(err), _) => Err(format!("could not look up the attached files: {err}")),
            };
            match added {
                Ok(added) => *answer = added,
                Err(message) => {
                    tracing::warn!(turn = %turn.id, message, "could not send an answer's files");
                    *answer = format!(
                        "{answer}\n\n(The user attached files that could not be passed on: {message})"
                    );
                }
            }
        }
    }

    /// Resolve every unanswered permission request of the turn as `by` (`Cancel` denies, with no
    /// message). One that was answered meanwhile is left as it is.
    /// A goal turn waits on the user: the goal stops and says so.
    async fn goal_waits(&self, turn: &ChatTurn, why: &str) {
        if turn.goal_step.is_none() {
            return;
        }
        if let Err(err) = self.store.stop_waiting_goal(turn.id, why).await {
            tracing::warn!(%err, turn = %turn.id, "could not stop the chat's goal");
        }
    }

    /// A turn a restart cut off (found RUNNING at a claim, now settled INTERRUPTED) goes on: one
    /// new turn, sent by otd, in the chat's same agent session. Never for a turn the user stopped
    /// (`cancel_requested_at`), one cut off over a day ago, one that is itself such a
    /// continuation (at most one automatic resume per turn), or with `chat.continueAfterRestart`
    /// off for the chat's first repository. A chat with no session yet (the agent never reported one) gets the original message
    /// again instead, unless that message was not the user's. Any failure is logged: the turn stays
    /// interrupted, as it was before this existed.
    async fn continue_after_restart(&self, turn: &ChatTurn) {
        if let Err(err) = self.try_continue_after_restart(turn).await {
            tracing::warn!(turn = %turn.id, %err, "could not continue an interrupted turn after the restart");
        }
    }

    async fn try_continue_after_restart(&self, turn: &ChatTurn) -> Result<(), StoreError> {
        if turn.cancel_requested_at.is_some() || turn.kind != ot_store::domain::ChatTurnKind::Prompt
        {
            return Ok(());
        }
        let cut_off = turn.started_at.unwrap_or(turn.created_at).0;
        if ot_store::domain::UnixMillis::now()
            .0
            .saturating_sub(cut_off)
            > RESTART_RESUME_WINDOW_MS
        {
            return Ok(());
        }
        let key = SettingKey::ChatContinueAfterRestart;
        let on = self
            .store
            .chat_setting(turn.chat_id, key)
            .await?
            .as_bool()
            .unwrap_or(true);
        if !on {
            return Ok(());
        }
        let continuation = turn.app_sent && turn.prompt == RESTART_RESUME_PROMPT;
        if continuation {
            return Ok(());
        }
        let Some(chat) = self.store.get_chat(turn.chat_id).await? else {
            return Ok(());
        };
        if chat.archived_at.is_some() || chat.deleted_at.is_some() {
            return Ok(());
        }
        let prompt = if chat.resume_session_id.is_some() {
            RESTART_RESUME_PROMPT.to_owned()
        } else if turn.app_sent {
            return Ok(());
        } else {
            turn.prompt.clone()
        };
        let sent = self
            .store
            .send_app_chat_turn(NewChatTurn {
                chat_id: turn.chat_id,
                prompt,
                model: turn.model.clone(),
                effort: turn.effort.clone(),
                access: turn.access,
                targets: turn.targets.clone(),
                enqueue: false,
                subject: turn.subject,
                attachments: Vec::new(),
            })
            .await?;
        tracing::info!(chat = %turn.chat_id, turn = %sent.id, "continuing a turn the restart cut off");
        Ok(())
    }

    async fn resolve_pending(&self, turn_id: ChatTurnId, by: PermissionResolvedBy) {
        loop {
            let request = match self.store.pending_permission_request(turn_id).await {
                Ok(Some(request)) => request,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(%err, turn = %turn_id, "could not read pending permission requests");
                    return;
                }
            };
            let answer = PermissionAnswer::Deny { message: None };
            match self
                .store
                .answer_permission_request(turn_id, &request.request_id, answer, by)
                .await
            {
                Ok(_) | Err(StoreError::Refused(Refusal::PermissionAlreadyAnswered { .. })) => {}
                Err(err) => {
                    tracing::warn!(%err, turn = %turn_id, "could not resolve a permission request");
                    return;
                }
            }
        }
    }

    /// Settle the turn, tell subscribers, and, after a `COMPLETED` turn, start the queue's next.
    /// A turn someone else already settled is left alone.
    async fn settle(
        &self,
        turn: &ChatTurn,
        status: TurnStatus,
        outcome: Option<&str>,
        cost_usd: Option<f64>,
    ) {
        self.settle_with_reply(turn, status, outcome, cost_usd, None, false)
            .await;
    }

    /// [`Self::settle`] for a turn that ended with `reply`: a bound task is settled from it.
    async fn settle_with_reply(
        &self,
        turn: &ChatTurn,
        status: TurnStatus,
        outcome: Option<&str>,
        cost_usd: Option<f64>,
        reply: Option<&str>,
        changed: bool,
    ) {
        // Every repository is snapshotted again as the turn settles, before the queue's next turn
        // can start (OT plan a2a61f62); a failure there never fails the turn.
        crate::snapshots::snapshot_turn_end(
            &self.store,
            &self.git,
            turn,
            &CancellationToken::new(),
        )
        .await;
        self.settle_without_end_snapshot(turn, status, outcome, cost_usd, reply, changed)
            .await;
    }

    /// [`Self::settle`] without the end-of-turn snapshot: for a turn a dead runner left behind,
    /// whose working trees may have been edited since.
    async fn settle_without_end_snapshot(
        &self,
        turn: &ChatTurn,
        status: TurnStatus,
        outcome: Option<&str>,
        cost_usd: Option<f64>,
        reply: Option<&str>,
        changed: bool,
    ) {
        self.end_native_subagents(turn, status).await;
        match self
            .store
            .finish_chat_turn_reporting(
                turn.id,
                status,
                outcome,
                cost_usd,
                Some(TurnReport {
                    reply: reply.unwrap_or_default(),
                    changed,
                }),
            )
            .await
        {
            Ok(_) => {
                // A secret asked for as the run ended, after its requests were resolved: nothing can
                // be recorded for a settled turn, so this is the last of them.
                let by = if status == TurnStatus::Cancelled {
                    PermissionResolvedBy::Cancel
                } else {
                    PermissionResolvedBy::Interrupted
                };
                self.resolve_pending(turn.id, by).await;
                if status == TurnStatus::Completed {
                    // A chat delegated for an OT task settles it from the final reply on a clean
                    // finish: `BLOCKED:` blocks it, anything else completes it (plan 01a25266,
                    // decision 7, changed); a failure here never fails the turn.
                    if let Err(err) = self.store.settle_chat_task(turn.chat_id, reply).await {
                        tracing::warn!(%err, chat = %turn.chat_id, "could not settle the chat's task");
                    }
                    self.start_next(turn.chat_id).await;
                }
            }
            Err(err) => tracing::warn!(%err, turn = %turn.id, "could not settle a chat turn"),
        }
    }

    /// The queue's next turn gets its job. `FAILED`, `CANCELLED` and `INTERRUPTED` never get here:
    /// they pause the queue until the user sends again.
    async fn start_next(&self, chat_id: ChatId) {
        let next = match self.store.next_queued_turn(chat_id).await {
            Ok(Some(next)) => next,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, chat = %chat_id, "could not read the chat's queue");
                return;
            }
        };
        match self.store.enqueue_turn_job(next.id).await {
            Ok(_) => {}
            Err(err) => tracing::warn!(%err, turn = %next.id, "could not start the next turn"),
        }
    }

    async fn turn(&self, id: ChatTurnId) -> Result<Option<ChatTurn>, HandlerError> {
        self.store.get_chat_turn(id).await.map_err(retryable)
    }

    async fn another_running(&self, turn: &ChatTurn) -> Result<bool, HandlerError> {
        let turns = self
            .store
            .list_chat_turns(turn.chat_id)
            .await
            .map_err(retryable)?;
        Ok(turns
            .iter()
            .any(|other| other.id != turn.id && other.status == TurnStatus::Running))
    }

    /// Whether an automation started the turn, so no one may be watching it. Under full access such a
    /// turn never prompts; in any other mode it does, and a request nobody answers is refused after
    /// [`ChatConfig::unattended_wait`]. A lookup that fails counts as unattended, so no turn waits
    /// forever because of one.
    async fn unattended(&self, id: ChatTurnId) -> bool {
        match self.store.automation_run_for_turn(id).await {
            Ok(run) => run.is_some(),
            Err(err) => {
                tracing::warn!(%err, turn = %id, "could not tell whether an automation started the turn");
                true
            }
        }
    }

    async fn cancel_requested(&self, id: ChatTurnId) -> bool {
        match self.store.get_chat_turn(id).await {
            Ok(turn) => turn.is_some_and(|turn| turn.cancel_requested_at.is_some()),
            Err(err) => {
                tracing::warn!(%err, turn = %id, "could not check for a cancel");
                false
            }
        }
    }
}

/// How long the current turn's span waited for its agent's first event, recorded once.
fn record_first_event(first: &mut bool, began: Instant) {
    if std::mem::take(first) {
        let waited = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::Span::current().record("first_event_ms", waited);
    }
}

fn retryable(err: StoreError) -> HandlerError {
    HandlerError::retry(err.to_string())
}

impl Handler for ChatRunner {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != CHAT_TURN_JOB {
            return Err(HandlerError::fatal(format!(
                "not a chat turn job: {:?}",
                job.kind
            )));
        }
        let payload: ChatTurnPayload = serde_json::from_value(job.payload)
            .map_err(|err| HandlerError::fatal(format!("bad chat_turn payload: {err}")))?;
        self.run_job(payload, &cancel).await
    }
}

/// The prompt a compaction turn sends to a driver that cannot compact natively.
pub const SUMMARY_PROMPT: &str = "Summarise our conversation so far so that a fresh session can carry on from it: the goal, what was decided and done, the files involved, and what is left to do. Reply with the summary only.";

/// The task a turn is about.
struct SubjectTask {
    /// Its 1-based position in run order.
    position: usize,
    /// How many tasks the plan has.
    total: usize,
    id: TaskId,
    title: String,
}

/// What a turn about a plan (and maybe one of its tasks) is told before it starts.
fn subject_system_prompt(plan_id: PlanId, plan_title: &str, task: Option<&SubjectTask>) -> String {
    let mut prompt = format!(
        "You are working with the user on an OpenThrottle plan. Plan: {plan_title} (id {plan_id})."
    );
    match task {
        Some(SubjectTask {
            position,
            total,
            id,
            title,
        }) => prompt.push_str(&format!(
            " The user is looking at task {position} of {total}: {title} (id {id}). When they say \"this plan\" or \"this task\" they mean these."
        )),
        None => prompt.push_str(" When they say \"this plan\" they mean this one."),
    }
    prompt.push_str(
        " Read and change plans and tasks with the OpenThrottle MCP tools (ot-mcp); never ask the user for an id.",
    );
    prompt
}

/// The subject's prompt first, then the compaction seed's, when both apply.
fn join_system_prompts(subject: Option<String>, seed: Option<String>) -> Option<String> {
    match (subject, seed) {
        (Some(subject), Some(seed)) => Some(format!("{subject}\n\n{seed}")),
        (one, other) => one.or(other),
    }
}

/// Whether the chat's newest session begins mid-thread with nothing carried over: no driver
/// session to resume, no compaction summary, and it did not follow a `/clear`, which asks for a
/// blank start, or a fork by the agent itself, which brings its own context. Such a session is handed the thread's history ([`crate::handoff`]).
fn wants_handoff(sessions: &[ot_store::domain::AgentSession]) -> bool {
    use ot_store::domain::AgentSessionEnd;
    let [.., before, latest] = sessions else {
        return false;
    };
    latest.session_id.is_none()
        && latest.summary.is_none()
        && latest.after_turn_seq > 0
        && !matches!(
            before.end_reason,
            // A native fork carries the whole context in the agent's own session.
            None | Some(
                AgentSessionEnd::Cleared | AgentSessionEnd::Restarted | AgentSessionEnd::Forked
            )
        )
}

/// For the session an edit began, the last turn a `/clear` before it dropped.
fn cleared_before_edit(sessions: &[ot_store::domain::AgentSession]) -> Option<i64> {
    use ot_store::domain::AgentSessionEnd;
    let [.., before, _] = sessions else {
        return None;
    };
    if before.end_reason != Some(AgentSessionEnd::Rewound) {
        return None;
    }
    sessions
        .windows(2)
        .rev()
        .find(|pair| pair[0].end_reason == Some(AgentSessionEnd::Cleared))
        .map(|pair| pair[1].after_turn_seq)
}

/// What a session reseeded by a compaction is told before its first turn.
fn seeded_system_prompt(summary: &str) -> String {
    format!(
        "This conversation continues an earlier session whose context was compacted. A summary of it follows; carry on from it.\n\n{}",
        summary.trim()
    )
}

/// The agent's working directory and extra directories for a turn whose targets resolved to
/// `targets`, in order.
///
/// Without a thread folder, or when some target lies outside it (a turn that was pointed
/// elsewhere), the first target is the working directory and the rest are extra directories, as
/// for any chat (OT plan a2a61f62, decision 9). In a thread folder (decision 8) the folder is the
/// working directory and every target is an extra directory: they are its subfolders, but a
/// driver that scopes tool access by directory needs them named.
pub fn working_directories(
    thread_folder: Option<&str>,
    targets: Vec<PathBuf>,
) -> (Option<PathBuf>, Vec<PathBuf>) {
    // With no target the folder is the chat's own (`Chat::own_folder`), and `all` holds.
    if let Some(folder) = thread_folder.map(PathBuf::from)
        && targets.iter().all(|path| path.starts_with(&folder))
    {
        return (Some(folder), targets);
    }
    let mut targets = targets.into_iter();
    (targets.next(), targets.collect())
}

/// Whether a failed run's message says its model takes no picture. Providers word it their own
/// way, and none gives it a code, so this reads the words.
fn refuses_images(message: &str) -> bool {
    let message = message.to_lowercase();
    message.contains("image")
        && [
            "not support",
            "n't support",
            "unsupported",
            "not supported",
            "only supported by",
            "not a multimodal",
            "not multimodal",
        ]
        .iter()
        .any(|words| message.contains(words))
}

#[cfg(test)]
mod handoff_tests {
    use super::wants_handoff;
    use ot_store::domain::{AgentSession, AgentSessionEnd, ChatId, UnixMillis};

    fn session(seq: i64, after: i64, end: Option<AgentSessionEnd>) -> AgentSession {
        AgentSession {
            chat_id: ChatId::new_v7(),
            seq,
            session_id: None,
            after_turn_seq: after,
            started_at: UnixMillis(0),
            ended_at: end.map(|_| UnixMillis(0)),
            end_reason: end,
            summary: None,
            compact_turn_seq: None,
            driver: "claude".to_owned(),
        }
    }

    #[test]
    fn only_a_session_begun_mid_thread_without_a_clear_or_summary_wants_history() {
        assert!(!wants_handoff(&[session(1, 0, None)]));
        let compacted = Some(AgentSessionEnd::Compacted);
        assert!(wants_handoff(&[
            session(1, 0, compacted),
            session(2, 3, None)
        ]));
        let cleared = Some(AgentSessionEnd::Cleared);
        assert!(!wants_handoff(&[
            session(1, 0, cleared),
            session(2, 3, None)
        ]));
        // A fork by the agent brings its context; a fork through the handoff needs the history.
        let native = Some(AgentSessionEnd::Forked);
        assert!(!wants_handoff(&[
            session(1, 0, native),
            session(2, 3, None)
        ]));
        let history = Some(AgentSessionEnd::ForkedWithHistory);
        assert!(wants_handoff(&[
            session(1, 0, history),
            session(2, 3, None)
        ]));
        let mut seeded = session(2, 3, None);
        seeded.summary = Some("s".to_owned());
        assert!(!wants_handoff(&[session(1, 0, compacted), seeded]));
    }
}

#[cfg(test)]
mod attendance_tests {
    use std::time::{Duration, Instant};

    use super::Attendance;

    #[test]
    fn a_users_answer_restores_the_full_wait_after_an_expiry() {
        const WAIT: Duration = Duration::from_secs(600);
        let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs));
        let mut attendance = Attendance {
            wait: Some(WAIT),
            ..Attendance::default()
        };
        let mut asked = attendance.waiting("a".to_owned());
        assert!(!attendance.expired(&asked));
        asked.since = ago(601).expect("an uptime of ten minutes");
        assert!(attendance.expired(&asked));

        attendance.absent = true;
        let next = attendance.waiting("b".to_owned());
        assert!(attendance.expired(&next), "refused at once");

        // Everything still open waits in full again, and so does what comes next.
        attendance.user_answered();
        assert!(!attendance.expired(&asked) && !attendance.expired(&next));
        assert!(!attendance.expired(&attendance.waiting("c".to_owned())));

        // A turn a person started has no limit.
        attendance.wait = None;
        attendance.answered = None;
        assert!(!attendance.expired(&asked));
    }
}

#[cfg(test)]
mod image_refusal_tests {
    use super::refuses_images;

    #[test]
    fn a_models_refusal_of_a_picture_is_recognised() {
        for message in [
            "this model does not support image input",
            "Error: 'llama3' doesn't support images",
            "Invalid content type. image_url is only supported by certain models.",
            "400 Unsupported content: image",
        ] {
            assert!(refuses_images(message), "{message}");
        }
        for message in [
            "docker image not found",
            "this model does not support tools",
        ] {
            assert!(!refuses_images(message), "{message}");
        }
    }
}
