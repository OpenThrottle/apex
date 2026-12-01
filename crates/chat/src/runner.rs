//! The `chat_turn` job handler.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use ot_agents::process::{self, RunError};
use ot_agents::{
    AccountResolver, AgentEvent, Drivers, Outcome, PermissionMode, RunRequest, Session,
};
use ot_git::Git;
use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{
    AgentAccount, Chat, ChatAgentEvent, ChatId, ChatRunOutcome, ChatTurn, ChatTurnId, TurnStatus,
    UnattributedReason,
};
use ot_store::{CHAT_TURN_JOB, Store, StoreError};

use crate::worktrees::{WorktreeError, create_turn_worktree};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// A `chat_turn` job's payload, as the store writes it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnPayload {
    pub chat_id: ChatId,
    pub turn_id: ChatTurnId,
}

/// Runner timing, and where a scheduled turn's new worktrees go.
#[derive(Clone, Debug)]
pub struct ChatConfig {
    /// How often a running turn checks whether a cancel was requested.
    pub cancel_poll: Duration,
    /// How often a turn waiting behind a running turn of its chat looks again.
    pub busy_poll: Duration,
    /// New worktrees for scheduled turns are created here (the plan runs' root).
    pub worktrees_root: PathBuf,
    /// The git program.
    pub git: OsString,
}

impl Default for ChatConfig {
    fn default() -> Self {
        Self {
            cancel_poll: Duration::from_millis(250),
            busy_poll: Duration::from_millis(250),
            worktrees_root: std::env::temp_dir().join("ot-worktrees"),
            git: "git".into(),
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
    /// Which account a turn bills, resolved as it starts.
    accounts: AccountResolver,
}

/// How the agent process stopped being watched.
enum Ended {
    Exited(Result<process::Exit, RunError>),
    Cancelled,
    LeaseLost,
}

/// What a run's events added up to.
#[derive(Default)]
struct Seen {
    finished: Option<(Outcome, Option<f64>)>,
}

impl ChatRunner {
    #[must_use]
    pub fn new(store: Store, drivers: Drivers, config: ChatConfig) -> Self {
        let accounts = AccountResolver::drivers(drivers.clone());
        Self {
            store,
            drivers,
            git: Git::new(config.git.clone()),
            config,
            accounts,
        }
    }

    /// Resolve the account a turn bills through `accounts` instead of the drivers' own probes
    /// (tests give a stub).
    #[must_use]
    pub fn with_account_resolver(mut self, accounts: AccountResolver) -> Self {
        self.accounts = accounts;
        self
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
            // Only a dead runner leaves a turn RUNNING at a claim: never re-run the prompt.
            TurnStatus::Running => {
                self.settle(
                    &turn,
                    TurnStatus::Interrupted,
                    Some("the daemon stopped while this turn was running"),
                    None,
                )
                .await;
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

        // The account is stamped as the turn starts. A probe that cannot tell leaves it unset: it
        // never fails the turn.
        let account = match self.store.get_chat(turn.chat_id).await.map_err(retryable)? {
            Some(chat) => self.accounts.resolve(&chat.driver).await,
            None => AgentAccount::unattributed(UnattributedReason::ProbeFailed),
        };
        let started = self
            .store
            .start_chat_turn_with_account(turn.id, account.identity())
            .await
            .map_err(retryable)?;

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
            Err(WorktreeError::Failed(message)) => {
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        let fork_from = match self.store.chat_fork_session(chat.id).await {
            Ok(fork_from) => fork_from,
            Err(err) => {
                let message = format!("could not read the chat's fork: {err}");
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };
        let request = match self.request(&chat, fork_from, &started).await {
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
        let spec = match driver.command(&request) {
            Ok(spec) => spec,
            Err(message) => {
                self.settle(&started, TurnStatus::Failed, Some(&message), None)
                    .await;
                return Ok(());
            }
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut seen = Seen::default();
        let ended = {
            // Dropping this future at the end of the block kills the child.
            let run = process::run(&*driver, spec, tx);
            tokio::pin!(run);
            let mut tick = tokio::time::interval(self.config.cancel_poll);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    res = &mut run => break Ended::Exited(res),
                    Some(event) = rx.recv() => self.record(&started, event, &mut seen).await,
                    _ = tick.tick() => {
                        if self.cancel_requested(started.id).await {
                            break Ended::Cancelled;
                        }
                    }
                    () = cancel.cancelled() => break Ended::LeaseLost,
                }
            }
        };
        // Whatever the agent said before it stopped is kept.
        while let Ok(event) = rx.try_recv() {
            self.record(&started, event, &mut seen).await;
        }

        let cost = seen.finished.as_ref().and_then(|(_, cost)| *cost);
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
                self.settle(&started, TurnStatus::Failed, Some(&err.to_string()), cost)
                    .await;
            }
            Ended::Exited(Ok(_)) => {
                let (status, outcome) = match seen.finished.map(|(outcome, _)| outcome) {
                    Some(Outcome::Success) => (TurnStatus::Completed, None),
                    Some(Outcome::Error { message }) => (TurnStatus::Failed, Some(message)),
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
                        Some("the agent ended without a result".to_owned()),
                    ),
                };
                self.settle(&started, status, outcome.as_deref(), cost)
                    .await;
            }
        }
        Ok(())
    }

    /// A turn that asks for a new worktree gets it now, before the agent runs; the turn comes
    /// back with the new checkout as its target.
    async fn ensure_worktree(
        &self,
        turn: &ChatTurn,
        cancel: &CancellationToken,
    ) -> Result<ChatTurn, WorktreeError> {
        let request = match self.store.chat_turn_worktree(turn.id).await? {
            Some(request) if turn.targets.is_empty() => request,
            _ => return Ok(turn.clone()),
        };
        let checkout = create_turn_worktree(
            &self.store,
            &self.git,
            &self.config.worktrees_root,
            turn.id,
            &request,
            cancel,
        )
        .await?;
        tracing::info!(turn = %turn.id, path = %checkout.path, "created a worktree for a turn");
        self.store
            .get_chat_turn(turn.id)
            .await?
            .ok_or_else(|| WorktreeError::Failed("the turn is gone".to_owned()))
    }

    /// The run to start: the first target is the working directory and the rest extra
    /// directories, resolved from checkout ids; the chat's session resumes when it has one.
    /// A chat forked from another (`fork_from` is the source's session) forks it on its first
    /// turn, into a session of its own; once that session has started, the turns resume it.
    async fn request(
        &self,
        chat: &Chat,
        fork_from: Option<String>,
        turn: &ChatTurn,
    ) -> Result<RunRequest, String> {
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
        let mut paths = paths.into_iter();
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
        Ok(RunRequest {
            prompt: turn.prompt.clone(),
            session,
            model: turn.model.clone(),
            permission: PermissionMode::from(turn.access),
            effort: turn.effort.clone(),
            append_system_prompt: None,
            cwd: paths.next(),
            add_dirs: paths.collect(),
            partial: true,
        })
    }

    /// Deltas go live only; each complete event is stored, then published by the store.
    async fn record(&self, turn: &ChatTurn, event: AgentEvent, seen: &mut Seen) {
        let stored = match event {
            AgentEvent::TextDelta(text) => {
                self.store.publish_delta(turn.chat_id, turn.id, &text);
                return;
            }
            AgentEvent::Other { kind, .. } => {
                tracing::debug!(kind, "agent event not shown in chat");
                return;
            }
            AgentEvent::Text(text) => ChatAgentEvent::Text { text },
            AgentEvent::Thinking(text) => ChatAgentEvent::Thinking { text },
            AgentEvent::ToolCall { id, name, input } => {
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
                };
                seen.finished = Some((outcome, cost_usd));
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

    /// Settle the turn, tell subscribers, and, after a `COMPLETED` turn, start the queue's next.
    /// A turn someone else already settled is left alone.
    async fn settle(
        &self,
        turn: &ChatTurn,
        status: TurnStatus,
        outcome: Option<&str>,
        cost_usd: Option<f64>,
    ) {
        match self
            .store
            .finish_chat_turn(turn.id, status, outcome, cost_usd)
            .await
        {
            Ok(_) => {
                if status == TurnStatus::Completed {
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
