//! What happens in a thread's checkouts when it settles (plan 01a2bf50, decisions 12 to 14): its
//! `stopOnSettle` terminals are stopped, then its repositories' `runOnSettle` actions run.
//!
//! Settling cancels nothing, and does nothing here itself: the store records the change
//! ([`ot_store::ChatSettle`]) whoever made it, and [`Service::settle_actions_loop`] acts on it once
//! no turn is in flight. A thread brought back before then owes nothing.
//!
//! - **Stop.** Only terminals started from the settled thread, and only once no other active thread
//!   uses their checkout. What still waits for that is kept in memory: terminals end with the daemon.
//! - **Run.** One `settle_script` job per action and managed worktree, on a worker of its own, so
//!   scripts run one at a time across the daemon. Whether it may run is asked again just before it
//!   starts; one that may not is dropped. Success closes its terminal. Failure keeps it and raises a
//!   notice, and the thread stays settled. The job says when its script started, so one that a
//!   restart cut off is reported and never run twice.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jsonrpsee::types::ErrorObjectOwned;
use ot_api::domain::{
    ChatId, Checkout, CheckoutKind, JobId, ProjectAction, SharedActionApproval, UnixMillis,
};
use ot_api::{HostNotice, HostNoticeKind, RpcResult, TerminalExit, TerminalId, codes};
use ot_jobs::{HandlerError, Job};
use ot_store::{ChatSettle, SettleScript, SettleScriptPayload, StoreError};
use ot_terminal::Terminal;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::actions::exit_of;
use crate::rpc::store_error;

/// How often to look again when no chat write said to: a terminal dismissed, a turn's end missed.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// The most failures held at once; the oldest go first.
const MAX_FAILURES: usize = 20;
/// How long a failure with no terminal to dismiss is held.
const HOLD_WITHOUT_TERMINAL: i64 = 24 * 60 * 60 * 1000;

/// What the daemon remembers between looks.
#[derive(Debug, Default)]
pub(crate) struct SettleState {
    /// Settled threads whose terminals are still to be stopped, by the settle that asked for it.
    stops: Mutex<HashMap<ChatId, UnixMillis>>,
    /// The kept terminal of each failure's notice, by the notice's id.
    failed: Mutex<HashMap<String, TerminalId>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a settle may stop or run `action`: the user's own, or a shared one approved as it is.
fn allowed(action: &ProjectAction) -> bool {
    action
        .shared
        .as_ref()
        .is_none_or(|shared| shared.approval == SharedActionApproval::Approved)
}

/// `10 minutes`, or seconds for a limit under a minute.
fn length(limit: Duration) -> String {
    let (count, unit) = match limit.as_secs() {
        seconds @ 0..60 => (seconds, "second"),
        seconds => (seconds / 60, "minute"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

impl Service {
    /// Act on settled threads until `shutdown`: after each chat write, and now and then.
    pub(crate) async fn settle_actions_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let wake = self.store.settle_wake();
        while !*shutdown.borrow() {
            self.settle_step().await;
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(LOOK_EVERY) => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    async fn settle_step(&self) {
        match self.store.due_settles().await {
            Ok(due) => {
                for settle in due {
                    if let Err(err) = self.act_on_settle(settle).await {
                        tracing::warn!(%err, chat = %settle.chat_id, "could not act on a settled chat");
                    }
                }
            }
            Err(err) => tracing::warn!(%err, "could not look for settled chats"),
        }
        let waiting: Vec<ChatSettle> = locked(&self.settle_state.stops)
            .iter()
            .map(|(chat_id, settled_at)| ChatSettle {
                chat_id: *chat_id,
                settled_at: *settled_at,
            })
            .collect();
        for settle in waiting {
            self.stop_for(settle).await;
        }
        self.end_settle_notices();
    }

    /// Stop what the settle stops, then queue what it runs.
    async fn act_on_settle(&self, settle: ChatSettle) -> RpcResult<()> {
        let Some(chat) = self
            .store
            .get_chat(settle.chat_id)
            .await
            .map_err(store_error)?
        else {
            return Ok(());
        };
        locked(&self.settle_state.stops).insert(settle.chat_id, settle.settled_at);
        self.stop_for(settle).await;
        let mut scripts = Vec::new();
        for id in &chat.targets {
            let Some(checkout) = self.store.get_checkout(*id).await.map_err(store_error)? else {
                continue;
            };
            if !runs_scripts(&checkout) {
                continue;
            }
            let actions = self.merged_actions(checkout.repository_id).await?;
            scripts.extend(
                actions
                    .into_iter()
                    .filter(|action| action.run_on_settle && allowed(action))
                    .map(|action| SettleScript {
                        checkout_id: checkout.id,
                        action_id: action.id,
                        action_name: action.name,
                    }),
            );
        }
        let claimed = self
            .store
            .claim_settle(settle, &scripts)
            .await
            .map_err(store_error)?;
        if claimed && !scripts.is_empty() {
            tracing::info!(chat = %settle.chat_id, scripts = scripts.len(), "queued a settled chat's actions");
        }
        Ok(())
    }

    /// Stop the settled thread's `stopOnSettle` terminals that nothing else needs, and forget the
    /// settle unless one has to wait.
    async fn stop_for(&self, settle: ChatSettle) {
        match self.stop_terminals_of(settle).await {
            Ok(true) => {
                locked(&self.settle_state.stops).remove(&settle.chat_id);
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(%err, chat = %settle.chat_id, "could not stop a settled chat's terminals");
            }
        }
    }

    /// `true` when nothing is left to stop.
    async fn stop_terminals_of(&self, settle: ChatSettle) -> RpcResult<bool> {
        let started = self.terminals.started_from(settle.chat_id);
        if started.is_empty() || !self.still_settled(settle).await.map_err(store_error)? {
            return Ok(true);
        }
        if self
            .store
            .chat_is_running(settle.chat_id)
            .await
            .map_err(store_error)?
        {
            return Ok(false);
        }
        let mut waits = false;
        let mut stopping = tokio::task::JoinSet::new();
        for (terminal, action, checkout) in started {
            let Some(checkout) = self
                .store
                .get_checkout(checkout)
                .await
                .map_err(store_error)?
            else {
                continue;
            };
            let stops = self
                .merged_actions(checkout.repository_id)
                .await?
                .iter()
                .any(|found| found.id == action && found.stop_on_settle && allowed(found));
            if !stops {
                continue;
            }
            if self
                .store
                .checkout_used_by_others(checkout.id, settle.chat_id)
                .await
                .map_err(store_error)?
            {
                waits = true;
                continue;
            }
            stopping.spawn(async move { terminal.stop().await });
        }
        while stopping.join_next().await.is_some() {}
        Ok(!waits)
    }

    /// Whether the thread has stayed settled since `settle`.
    async fn still_settled(&self, settle: ChatSettle) -> Result<bool, StoreError> {
        Ok(self
            .store
            .get_chat(settle.chat_id)
            .await?
            .is_some_and(|chat| {
                chat.deleted_at.is_none() && chat.settled_at == Some(settle.settled_at)
            }))
    }

    /// Raise the notice of a script that did not finish well. `ended` completes "It ran because the
    /// thread … settled".
    async fn settle_script_failed(
        &self,
        job: JobId,
        script: &SettleScriptPayload,
        terminal: Option<&TerminalId>,
        ended: &str,
    ) {
        let thread = match self.store.get_chat(script.chat_id).await {
            Ok(Some(chat)) => format!("the thread “{}”", chat.title),
            _ => "a thread".to_owned(),
        };
        let notice = HostNotice {
            id: format!("settle-{job}"),
            kind: HostNoticeKind::SettleScript,
            title: format!("{} failed", script.action_name),
            text: format!("It runs when a thread settles. After {thread} settled, {ended}."),
            raised_at: UnixMillis::now(),
            run: None,
            chat_id: Some(script.chat_id),
            automation_id: None,
        };
        if let Some(terminal) = terminal {
            locked(&self.settle_state.failed).insert(notice.id.clone(), terminal.clone());
        }
        self.host_state.notices.send_modify(|held| {
            held.push(notice);
            let settle = |notice: &HostNotice| notice.kind == HostNoticeKind::SettleScript;
            while held.iter().filter(|notice| settle(notice)).count() > MAX_FAILURES {
                if let Some(oldest) = held.iter().position(settle) {
                    held.remove(oldest);
                }
            }
        });
    }

    /// End the notices whose terminal is gone (dismissed, or the action ran again), and those that
    /// never had one after a day.
    fn end_settle_notices(&self) {
        let mut failed = locked(&self.settle_state.failed);
        let oldest = UnixMillis::now().0 - HOLD_WITHOUT_TERMINAL;
        self.host_state.notices.send_if_modified(|held| {
            let before = held.len();
            held.retain(|notice| {
                notice.kind != HostNoticeKind::SettleScript
                    || match failed.get(&notice.id) {
                        Some(terminal) => self.terminals.find(terminal).is_some(),
                        None => notice.raised_at.0 > oldest,
                    }
            });
            failed.retain(|id, _| held.iter().any(|notice| notice.id == *id));
            held.len() != before
        });
    }
}

/// Scripts run only in a worktree otd manages, never in a checkout the user works in.
fn runs_scripts(checkout: &Checkout) -> bool {
    checkout.kind == CheckoutKind::Worktree && checkout.managed
}

/// Runs the `settle_script` jobs.
#[derive(Debug)]
pub(crate) struct SettleScripts {
    pub(crate) service: Service,
    /// `true` once `otd` is stopping, which stops every terminal.
    pub(crate) shutdown: watch::Receiver<bool>,
}

fn again(err: impl std::fmt::Display) -> HandlerError {
    HandlerError::retry(err.to_string())
}

impl SettleScripts {
    pub(crate) async fn handle(
        &self,
        job: Job,
        cancel: CancellationToken,
    ) -> Result<(), HandlerError> {
        let id = JobId::from(job.id);
        let script: SettleScriptPayload = serde_json::from_value(job.payload)
            .map_err(|err| HandlerError::fatal(format!("payload: {err}")))?;
        if script.started {
            return self
                .failed(
                    id,
                    &script,
                    None,
                    "it was cut off when OpenThrottle stopped, and was not run again",
                )
                .await;
        }
        match self.start(id, &script, &cancel).await? {
            Start::Dropped(why) => {
                tracing::info!(chat = %script.chat_id, action = %script.action_name, why, "did not run a settled chat's action");
                Ok(())
            }
            Start::Failed(why) => self.failed(id, &script, None, &why).await,
            Start::Running(terminal) => self.follow(id, &script, &terminal, &cancel).await,
        }
    }

    /// Start the script if it may still run. Holds the repository's lock, under which cleanup
    /// removes worktrees: each finds what the other did.
    async fn start(
        &self,
        job: JobId,
        script: &SettleScriptPayload,
        cancel: &CancellationToken,
    ) -> Result<Start, HandlerError> {
        const GONE: Start = Start::Dropped("its worktree is gone");
        let service = &self.service;
        let store = &service.store;
        let Some(checkout) = store
            .get_checkout(script.checkout_id)
            .await
            .map_err(again)?
        else {
            return Ok(GONE);
        };
        let primary = store
            .list_checkouts(Some(checkout.repository_id))
            .await
            .map_err(again)?
            .into_iter()
            .find(|other| other.kind == CheckoutKind::Primary);
        let _locked = match &primary {
            Some(primary) => Some(
                ot_git::lock_repository(Path::new(&primary.path), cancel)
                    .await
                    .map_err(again)?,
            ),
            None => None,
        };
        // Read again: cleanup may have held the lock.
        let Some(checkout) = store
            .get_checkout(script.checkout_id)
            .await
            .map_err(again)?
            .filter(|checkout| Path::new(&checkout.path).is_dir())
        else {
            return Ok(GONE);
        };
        if !runs_scripts(&checkout) {
            return Ok(Start::Dropped("its checkout is not a managed worktree"));
        }
        let settle = ChatSettle {
            chat_id: script.chat_id,
            settled_at: script.settled_at,
        };
        if !service.still_settled(settle).await.map_err(again)? {
            return Ok(Start::Dropped("the thread is no longer settled"));
        }
        if store.chat_is_running(script.chat_id).await.map_err(again)? {
            return Ok(Start::Dropped("a turn is running"));
        }
        if store
            .checkout_used_by_others(checkout.id, script.chat_id)
            .await
            .map_err(again)?
        {
            return Ok(Start::Dropped("something else uses the worktree"));
        }
        let action = match service.runnable_action(script.action_id, &checkout).await {
            Ok(action) if action.run_on_settle => action,
            Ok(_) => return Ok(Start::Dropped("it no longer runs on settle")),
            Err(err) if refused(&err) => {
                return Ok(Start::Dropped("it is gone, or not approved as it is now"));
            }
            Err(err) => return Err(again(err.message())),
        };
        if service.terminals.running(action.id, checkout.id).is_some() {
            return Ok(Start::Failed(
                "it was already running in the worktree, so it was not started".to_owned(),
            ));
        }
        store.mark_settle_script_started(job).await.map_err(again)?;
        Ok(
            match service.start_terminal(&action, &checkout, Some(script.chat_id)) {
                Ok(started) => match service.terminals.find(&started.id) {
                    Some(terminal) => Start::Running(Box::new(terminal)),
                    None => Start::Dropped("its terminal was dismissed"),
                },
                Err(err) => Start::Failed(format!("it could not start: {}", err.message())),
            },
        )
    }

    /// Wait for the script, no longer than the limit, and settle its terminal.
    async fn follow(
        &self,
        job: JobId,
        script: &SettleScriptPayload,
        terminal: &Terminal,
        cancel: &CancellationToken,
    ) -> Result<(), HandlerError> {
        let limit = self.service.config.settle_script_timeout;
        let exit = tokio::select! {
            exit = terminal.wait_exit() => Some(exit_of(exit)),
            () = tokio::time::sleep(limit) => None,
            () = cancel.cancelled() => {
                terminal.stop().await;
                return Err(HandlerError::retry("the lease was lost"));
            }
        };
        let id = TerminalId(terminal.id().to_string());
        let ended = match exit {
            Some(exit) if exit.success() => {
                // Already dismissed by hand is as good.
                let _ = self.service.terminals.dismiss(&id);
                return Ok(());
            }
            Some(TerminalExit::Code(code)) => format!("it ended with exit code {code}"),
            Some(TerminalExit::Signal(signal)) => format!("it was stopped by {signal}"),
            None => {
                terminal.stop().await;
                format!(
                    "it was stopped because it took longer than {}",
                    length(limit)
                )
            }
        };
        // Stopped with the daemon: the job stays marked as started, and the next start reports it.
        if *self.shutdown.borrow() {
            return Err(HandlerError::retry("otd is shutting down"));
        }
        // Whoever dismissed or restarted it by hand has seen it.
        if self.service.terminals.find(&id).is_none() {
            return Ok(());
        }
        self.failed(
            job,
            script,
            Some(&id),
            &format!("{ended}. Its terminal is still there"),
        )
        .await
    }

    async fn failed(
        &self,
        job: JobId,
        script: &SettleScriptPayload,
        terminal: Option<&TerminalId>,
        ended: &str,
    ) -> Result<(), HandlerError> {
        tracing::warn!(chat = %script.chat_id, action = %script.action_name, ended, "a settled chat's action failed");
        self.service
            .settle_script_failed(job, script, terminal, ended)
            .await;
        Err(HandlerError::fatal(ended))
    }
}

/// What became of starting a script.
enum Start {
    Running(Box<Terminal>),
    /// It may not run any more.
    Dropped(&'static str),
    /// It should have run and could not.
    Failed(String),
}

/// Whether a run was refused for good, rather than failing to find out.
fn refused(err: &ErrorObjectOwned) -> bool {
    [codes::NOT_FOUND, codes::ACTION_REFUSED, codes::INVALID].contains(&err.code())
}
