//! Command runs (plan 735b50a9): an automation whose action is one shell line, run by `otd` itself
//! with no agent, chat or turn.
//!
//! [`Service::fire`] starts either kind of automation. For a command it writes the `QUEUED` run and
//! hands it to a task of its own ([`Service::run_command`]): make the new worktree when the
//! automation asks for one, start the line in the user's login shell in a process group of its own,
//! copy what it prints to the run's log, and settle the run with its exit code.
//!
//! - **Stopping.** A cancel, a timeout (the scheduler's, `time_out_runs`) and a shutdown all stop
//!   the whole group: SIGTERM, then SIGKILL after a grace. A process the line leaves behind when
//!   it exits is stopped the same way, so nothing of a settled run keeps writing to its log. A
//!   shutdown leaves the run open for the next start to judge ([`crate::command_resume`]).
//! - **Environment.** An allowlist, as an agent's is ([`ot_agents::child_env`]): never otd's own
//!   secrets, nor the ids of a chat or loop run otd was itself started from.
//! - **Event.** What started the run is a JSON file named in `OT_EVENT_FILE`
//!   ([`crate::command_events`]), never part of the line or of any other variable.
//! - **Steps.** `ot step` in the script asks this otd (`OTD_SOCKET`) what the run has finished:
//!   [`crate::command_steps`].
//! - **Questions.** `ot ask` puts a question to a person: [`crate::command_questions`].
//! - **Log.** [`crate::command_log`] writes and reads it, [`crate::command_view`] serves it, and
//!   [`crate::command_cleanup`] deletes it.
//! - **PATH.** `-l` alone does not read `~/.zshrc`, and `-i` would give a pipeline job control and
//!   so process groups of its own. The PATH otd resolved from the interactive login shell
//!   ([`crate::path_env`]) is put back after the profile files ran instead.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ot_agents::child_env::{self, HostEnv};
use ot_agents::process::{STOP_GRACE, stop_tree};
use ot_api::PathSource;
use ot_api::domain::{
    Automation, AutomationRun, AutomationRunId, AutomationRunStatus, AutomationRunTrigger, ChatId,
    NewWebhookDelivery, UnixMillis, WorktreeRequest,
};
use ot_chat::worktrees::{WorktreeError, create_command_worktrees};
use ot_git::Git;
use ot_platform::files::{OwnerOnly as _, set_mode};
use ot_platform::process::{Tree, exit_signal};
use ot_store::{CommandEnd, FiredCommand, FiredRun, StoreError, WaitingFire};
use tokio::process::Command;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::command_events::{Event, WebhookCall};
use crate::command_log::{LogFile, copy_to_log};
use crate::path_env::Shell;

/// The folder of the logs, beside the database.
const LOGS_FOLDER: &str = "command-runs";
/// The most of a run's output that is kept (C13): its end.
const LOG_CAP: u64 = 10 * 1024 * 1024;
/// How long the last output may take to arrive once the command's group is gone. Only a process
/// that left the group (a daemon) can hold the pipe open past it.
pub(crate) const DRAIN_LIMIT: Duration = Duration::from_secs(2);
/// Carries the resolved PATH past the shell's profile files.
const PATH_VAR: &str = "OT_COMMAND_PATH";
/// What a command gets from otd's environment besides the base keys: where the user's own config
/// is, and the agent that holds their SSH keys, as a terminal has them.
const HOST_ENV: HostEnv = HostEnv {
    keys: &["SSH_AUTH_SOCK"],
    prefixes: &["XDG_"],
};
/// Set for what otd starts in a chat or a loop run. A command is neither.
const NEVER_PASSED: [&str; 2] = ["OT_CHAT_ID", "OT_RUN_ID"];

/// Why a command is being stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Cancelled,
    TimedOut,
    /// A finished step came back with another command, or a question with other choices (C15).
    StepChanged,
    /// otd is going away: the run stays open.
    Shutdown,
}

#[derive(Debug, Default)]
struct Live {
    stop: CancellationToken,
    /// The first reason given.
    why: Option<Stop>,
    /// The steps running now, each with the `ot step` process that runs it.
    steps: HashMap<String, u32>,
    /// The questions asked since it started, each with the `ot ask` process that waits.
    questions: HashMap<String, u32>,
}

#[derive(Debug, Default)]
struct Inner {
    live: HashMap<AutomationRunId, Live>,
    /// Set at shutdown: nothing starts any more.
    closed: bool,
}

/// The command runs this process is running.
#[derive(Debug, Default)]
pub(crate) struct CommandRuns {
    inner: Mutex<Inner>,
    /// Held while a question or its answer is recorded and its run's status follows
    /// ([`crate::command_questions`]).
    pub(crate) asking: tokio::sync::Mutex<()>,
    /// Woken when a question was answered or a run stopped waiting.
    pub(crate) questions_changed: Notify,
}

impl CommandRuns {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// List a run as live; `None` once otd is shutting down.
    fn register(&self, id: AutomationRunId) -> Option<CancellationToken> {
        let mut inner = self.inner();
        if inner.closed {
            return None;
        }
        Some(inner.live.entry(id).or_default().stop.clone())
    }

    /// Whether this process has the run.
    pub(crate) fn is_live(&self, id: AutomationRunId) -> bool {
        self.inner().live.contains_key(&id)
    }

    /// Whether otd is shutting down, so that nothing starts any more.
    pub(crate) fn is_closed(&self) -> bool {
        self.inner().closed
    }

    /// Ask a live run to stop; `false` when this process is not running it.
    pub(crate) fn stop(&self, id: AutomationRunId, why: Stop) -> bool {
        let mut inner = self.inner();
        let Some(live) = inner.live.get_mut(&id) else {
            return false;
        };
        live.why.get_or_insert(why);
        live.stop.cancel();
        true
    }

    /// Refuse a step of a run this process does not have, or is stopping.
    pub(crate) fn running(&self, id: AutomationRunId) -> Result<(), String> {
        match self.inner().live.get(&id) {
            Some(live) if live.why.is_none() => Ok(()),
            Some(_) => Err("the run is being stopped".to_owned()),
            None => Err(format!("run {id} is not running")),
        }
    }

    /// Take a step's name for the process `pid`, unless a living one has it.
    pub(crate) fn hold_step(
        &self,
        id: AutomationRunId,
        name: &str,
        pid: u32,
    ) -> Result<(), String> {
        self.running(id)?;
        let mut inner = self.inner();
        let Some(live) = inner.live.get_mut(&id) else {
            return Err(format!("run {id} is not running"));
        };
        if live.steps.get(name).is_some_and(|holder| alive(*holder)) {
            return Err(format!("step {name:?} is still running in this run"));
        }
        live.steps.insert(name.to_owned(), pid);
        Ok(())
    }

    pub(crate) fn holds_step(&self, id: AutomationRunId, name: &str, pid: u32) -> bool {
        self.inner()
            .live
            .get(&id)
            .is_some_and(|live| live.steps.get(name) == Some(&pid))
    }

    pub(crate) fn release_step(&self, id: AutomationRunId, name: &str, pid: u32) {
        if let Some(live) = self.inner().live.get_mut(&id)
            && live.steps.get(name) == Some(&pid)
        {
            live.steps.remove(name);
        }
    }

    /// What tells that a live run is being stopped, and why if it is already.
    pub(crate) fn stopping(
        &self,
        id: AutomationRunId,
    ) -> Option<(CancellationToken, Option<Stop>)> {
        let inner = self.inner();
        inner
            .live
            .get(&id)
            .map(|live| (live.stop.clone(), live.why))
    }

    /// The process `pid` waits for the answer to a live run's question.
    pub(crate) fn hold_question(&self, id: AutomationRunId, name: &str, pid: u32) {
        if let Some(live) = self.inner().live.get_mut(&id) {
            live.questions.insert(name.to_owned(), pid);
        }
    }

    /// The questions of a live run that a living process waits on; `None` when it asked none.
    pub(crate) fn held_questions(&self, id: AutomationRunId) -> Option<HashSet<String>> {
        let inner = self.inner();
        let asked = &inner.live.get(&id)?.questions;
        (!asked.is_empty()).then(|| {
            asked
                .iter()
                .filter(|(_, pid)| alive(**pid))
                .map(|(name, _)| name.clone())
                .collect()
        })
    }

    fn why(&self, id: AutomationRunId) -> Option<Stop> {
        self.inner().live.get(&id).and_then(|live| live.why)
    }

    fn remove(&self, id: AutomationRunId) {
        self.inner().live.remove(&id);
    }
}

/// Whether a process with this pid exists.
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    // Zero and below name groups, not a process.
    i32::try_from(pid)
        .is_ok_and(|pid| pid > 0 && !matches!(kill(Pid::from_raw(pid), None), Err(Errno::ESRCH)))
}

/// Off Unix, whether the system lists it.
#[cfg(not(unix))]
fn alive(pid: u32) -> bool {
    ot_host::process_started_at(pid).is_some()
}

/// What [`Service::fire`] started.
#[derive(Debug)]
pub(crate) enum Fired {
    Prompt(Box<FiredRun>),
    Command(Box<AutomationRun>),
    /// Nothing yet: the run waits its turn.
    Waiting(Box<AutomationRun>),
}

/// How a command's process ended, or why there was none.
#[derive(Debug)]
enum End {
    Exited(ExitStatus),
    /// Stopped by [`CommandRuns::stop`], which knows why.
    Stopped,
    Failed(String),
    /// It must not check out its pull request.
    Refused(String),
}

impl End {
    /// How the run settles; `None` leaves it open.
    fn settle(self, why: Option<Stop>) -> Option<CommandEnd> {
        let failed = |exit_code, outcome| CommandEnd {
            status: AutomationRunStatus::Failed,
            exit_code,
            outcome,
        };
        if why == Some(Stop::StepChanged) {
            // However its process ended: `mark_step_changed` or `mark_question_changed` has written the outcome.
            return Some(failed(None, None));
        }
        Some(match self {
            Self::Exited(status) => match (status.code(), exit_signal(status)) {
                (Some(0), _) => CommandEnd {
                    status: AutomationRunStatus::Completed,
                    exit_code: Some(0),
                    outcome: None,
                },
                (Some(code), _) => failed(Some(code), Some(format!("exited with code {code}"))),
                (None, Some(signal)) => failed(None, Some(format!("killed by signal {signal}"))),
                (None, None) => failed(None, Some(status.to_string())),
            },
            Self::Failed(reason) => failed(None, Some(reason)),
            Self::Refused(reason) => CommandEnd {
                status: AutomationRunStatus::Skipped,
                exit_code: None,
                outcome: Some(reason),
            },
            Self::Stopped => match why {
                Some(Stop::Shutdown) => return None,
                // The scheduler has written the timeout as its outcome.
                Some(Stop::TimedOut) => failed(None, None),
                Some(Stop::Cancelled | Stop::StepChanged) | None => CommandEnd {
                    status: AutomationRunStatus::Cancelled,
                    exit_code: None,
                    outcome: None,
                },
            },
        })
    }
}

/// Kills the tree if the task running it is dropped (the runtime is going away).
struct TreeGuard(Option<Tree>);

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if let Some(tree) = &self.0 {
            tree.kill();
        }
    }
}

/// A folder only the user can enter.
pub(crate) fn private_folder(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .owner_only()
        .create(path)?;
    // The mode above is only a new folder's.
    set_mode(path, 0o700)
}

pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .owner_only()
        .open(path)?;
    // The mode above is only a new file's.
    set_mode(path, 0o600)?;
    Ok(file)
}

/// `line`, preceded by what puts the PATH in [`PATH_VAR`] back. `None` for a shell whose syntax we
/// do not know.
fn with_path(shell: &Path, line: &str) -> Option<String> {
    Some(match Shell::of(shell)? {
        Shell::Zsh | Shell::Bash => {
            format!("export PATH=\"${PATH_VAR}\"; unset {PATH_VAR}; {line}")
        }
        Shell::Fish => {
            format!("set -gx PATH (string split : -- ${PATH_VAR}); set -e {PATH_VAR}; {line}")
        }
    })
}

/// `path` with `folder` after everything else, so `ot` is found where the user never linked it and
/// their own programs still come first.
fn with_folder(path: OsString, folder: Option<&Path>) -> OsString {
    let Some(folder) = folder.filter(|folder| folder.is_absolute()) else {
        return path;
    };
    let folders = std::env::split_paths(&path).chain([folder.to_owned()]);
    // A folder with a `:` in its name cannot be on a PATH.
    std::env::join_paths(folders).unwrap_or(path)
}

impl Service {
    /// Record a fire by the clock or by hand that waits its turn, for `reason`.
    pub(crate) async fn fire_later(
        &self,
        automation: &Automation,
        trigger: AutomationRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
        as_agent: bool,
        reason: &str,
    ) -> Result<Fired, StoreError> {
        let run_id = AutomationRunId::new_v7();
        let fire = WaitingFire {
            run_id,
            trigger,
            scheduled_for,
            prompt: None,
            delivery: None,
            item: None,
            reason,
            as_agent,
        };
        let event = automation
            .draft
            .command()
            .map(|_| Event::new(automation, run_id, trigger, scheduled_for));
        let run = self
            .queue_run(automation, fire, event.as_ref(), now)
            .await?;
        Ok(Fired::Waiting(Box::new(run)))
    }

    /// Fire an automation: a prompt's chat turn, or a command, which starts here. `as_agent` holds the
    /// caller to the automations an agent may fire.
    pub(crate) async fn fire(
        &self,
        automation: &Automation,
        trigger: AutomationRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
        as_agent: bool,
    ) -> Result<Fired, StoreError> {
        let (id, store) = (automation.id, &self.store);
        if automation.draft.command().is_none() {
            let fired = if as_agent {
                store
                    .fire_automation_as_agent(id, trigger, scheduled_for, now)
                    .await?
            } else {
                store
                    .fire_automation(id, trigger, scheduled_for, now)
                    .await?
            };
            self.steer_fired_run(automation, &fired).await;
            return Ok(Fired::Prompt(Box::new(fired)));
        }
        let run_id = AutomationRunId::new_v7();
        let event = Event::new(automation, run_id, trigger, scheduled_for);
        let run = if as_agent {
            let fired = store.fire_command_as_agent(id, run_id, trigger, scheduled_for, now);
            self.start_command(&event, fired).await?
        } else {
            let fired = store.fire_command(id, run_id, trigger, scheduled_for, now);
            self.start_command(&event, fired).await?
        };
        Ok(Fired::Command(Box::new(run)))
    }

    /// Start a webhook automation's command on `call`: a delivery to record with the run, which has
    /// passed every check, or a local fire (`ot automation fire`). With `wait`, the reason it cannot
    /// start yet, the run is recorded to wait its turn.
    pub(crate) async fn fire_webhook_command(
        &self,
        automation: &Automation,
        call: WebhookCall<'_>,
        delivery: Option<&NewWebhookDelivery>,
        wait: Option<&str>,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let run_id = AutomationRunId::new_v7();
        let due = delivery.map_or(now, |delivery| delivery.received_at);
        let event =
            Event::new(automation, run_id, AutomationRunTrigger::Webhook, due).webhook(call);
        if let Some(reason) = wait {
            let fire = WaitingFire {
                run_id,
                trigger: AutomationRunTrigger::Webhook,
                scheduled_for: now,
                prompt: None,
                delivery,
                item: None,
                reason,
                as_agent: false,
            };
            return self.queue_run(automation, fire, Some(&event), now).await;
        }
        let fired = self
            .store
            .fire_webhook_command(automation.id, run_id, delivery, now);
        self.start_command(&event, fired).await
    }

    /// Write the event file, then the run (`fired`), then start it.
    pub(crate) async fn start_command(
        &self,
        event: &Event<'_>,
        fired: impl Future<Output = Result<FiredCommand, StoreError>> + Send,
    ) -> Result<AutomationRun, StoreError> {
        Ok(self.spawn_command(self.with_event(event, fired).await?))
    }

    /// Write the event file, then the run (`written`). In that order, so no run that exists ever
    /// lacks its file.
    pub(crate) async fn with_event<T>(
        &self,
        event: &Event<'_>,
        written: impl Future<Output = Result<T, StoreError>> + Send,
    ) -> Result<T, StoreError> {
        let path = self.command_event(event.run_id);
        let written = match event.write(&path) {
            Ok(()) => written.await,
            Err(err) => Err(StoreError::Invalid(format!(
                "could not write its event file: {err}"
            ))),
        };
        if written.is_err() {
            let _ = std::fs::remove_file(&path);
        }
        written
    }

    /// Run a recorded command on a task of its own.
    pub(crate) fn spawn_command(&self, fired: FiredCommand) -> AutomationRun {
        let FiredCommand { run, worktree } = fired;
        if let Some(stop) = self.commands.register(run.id) {
            let (service, run) = (self.clone(), run.clone());
            tokio::spawn(async move { service.run_command(run, worktree, stop).await });
        }
        run
    }

    /// Stop a command run for `why`, whose process this otd may not have (a restart since).
    pub(crate) async fn stop_command(
        &self,
        run_id: AutomationRunId,
        why: Stop,
    ) -> Result<(), StoreError> {
        let live = self.commands.stop(run_id, why);
        self.stop_command_chats(run_id).await;
        if live {
            return Ok(());
        }
        if let Some(run) = self.store.get_automation_run(run_id).await?
            && run.status.is_open()
            && let Err(err) = crate::command_resume::stop_leftover(&run).await
        {
            tracing::warn!(run = %run_id, err, "could not stop a command an earlier otd started");
        }
        if let Some(end) = End::Stopped.settle(Some(why)) {
            self.store
                .settle_command_run(run_id, &end, self.now())
                .await?;
        }
        Ok(())
    }

    /// Stop the turns of the chats a run's script started (C11), once the run counts as stopped, so
    /// that a send meanwhile sees it (`chat.send` looks again after it sent).
    pub(crate) async fn stop_command_chats(&self, run_id: AutomationRunId) {
        let chats = match self.store.command_run_chats(run_id).await {
            Ok(chats) => chats,
            Err(err) => {
                tracing::warn!(%err, run = %run_id, "could not read the chats a command started");
                return;
            }
        };
        for chat in chats {
            if let Err(err) = self.stop_chat_turns(chat).await {
                tracing::warn!(%err, run = %run_id, %chat, "could not stop a chat with its run");
            }
        }
    }

    /// Stop the turn in flight of `chat` and of every chat below it, and a resume it waits for.
    pub(crate) async fn stop_chat_turns(&self, chat: ChatId) -> Result<(), StoreError> {
        for child in self.store.running_descendants(chat).await? {
            self.store.request_chat_cancel(child).await?;
        }
        self.store.request_chat_cancel(chat).await?;
        if let Some(found) = self.store.get_chat(chat).await?
            && found.resume_at.is_some()
        {
            self.store.cancel_chat_resume(chat).await?;
        }
        Ok(())
    }

    /// Stop every running command and wait for them, for the daemon's shutdown. Their runs stay
    /// open, and nothing more starts.
    pub async fn stop_commands(&self) {
        {
            let mut inner = self.commands.inner();
            inner.closed = true;
            for live in inner.live.values_mut() {
                live.why.get_or_insert(Stop::Shutdown);
                live.stop.cancel();
            }
        }
        let _ = tokio::time::timeout(STOP_GRACE + DRAIN_LIMIT, async {
            while !self.commands.inner().live.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    pub(crate) fn command_logs(&self) -> PathBuf {
        self.db_path.with_file_name(LOGS_FOLDER)
    }

    /// Where a run's log is.
    pub(crate) fn command_log(&self, run_id: AutomationRunId) -> PathBuf {
        self.command_logs().join(format!("{run_id}.log"))
    }

    /// One command run, from `QUEUED` to settled.
    async fn run_command(
        &self,
        run: AutomationRun,
        worktree: Option<WorktreeRequest>,
        stop: CancellationToken,
    ) {
        let id = run.id;
        let log = self.command_log(id);
        let started = self
            .store
            .start_command_run(id, &log.to_string_lossy(), self.now())
            .await;
        let end = match started {
            Ok(true) => self.execute(&run, worktree, &log, &stop).await,
            // Cancelled before it started.
            Ok(false) => End::Stopped,
            Err(err) => End::Failed(format!("could not start: {err}")),
        };
        if let Some(end) = end.settle(self.commands.why(id)) {
            tracing::info!(run = %id, status = %end.status, exit_code = ?end.exit_code, "a command run ended");
            if let Err(err) = self.store.settle_command_run(id, &end, self.now()).await {
                tracing::error!(%err, run = %id, "could not settle a command run");
            }
        }
        // After it settled, so a run that is not listed is not this process's to stop.
        self.commands.remove(id);
        // The scheduler cleans its worktree up and lets the Mac sleep.
        self.automation_changed().notify_one();
    }

    /// Make the folder ready, run the line in it and wait for its end.
    async fn execute(
        &self,
        run: &AutomationRun,
        worktree: Option<WorktreeRequest>,
        log_path: &Path,
        stop: &CancellationToken,
    ) -> End {
        // As it was handed over: a log it has already is from before it was resumed.
        let resumed = run.command.as_ref().is_some_and(|c| c.log_path.is_some());
        let log = if resumed {
            LogFile::reopen(log_path, LOG_CAP)
        } else {
            LogFile::create(log_path, LOG_CAP)
        };
        let mut log = match log {
            Ok(log) => log,
            Err(err) => return End::Failed(format!("could not create its log: {err}")),
        };
        if resumed {
            log.note("running again from the top; finished steps are skipped");
        }
        let folder = match worktree {
            Some(request) => {
                let made = create_command_worktrees(
                    &self.store,
                    &Git::new("git"),
                    &self.config.worktrees_root,
                    &self.worktree_defaults(),
                    run.id,
                    &request,
                    stop,
                )
                .await;
                match made {
                    Ok(made) => {
                        for notice in &made.notices {
                            log.note(notice);
                        }
                        made.checkouts.first().map(|c| c.path.clone())
                    }
                    Err(WorktreeError::Cancelled) => return End::Stopped,
                    Err(WorktreeError::CheckOutRefused(reason)) => {
                        log.note(&reason);
                        return End::Refused(reason);
                    }
                    Err(err) => {
                        let reason = format!("could not make its worktree: {err}");
                        log.note(&reason);
                        return End::Failed(reason);
                    }
                }
            }
            None => run.checkout_path.clone(),
        };
        let line = run.command.as_ref().map(|command| command.command.as_str());
        let (Some(folder), Some(line)) = (folder, line) else {
            return End::Failed("the run names no folder or no command".to_owned());
        };
        // A folder that is gone fails the spawn as a missing program would.
        if !Path::new(&folder).is_dir() {
            return End::Failed(format!("the folder {folder} no longer exists"));
        }
        // Never on a PATH the login shell is about to replace.
        tokio::select! {
            () = ot_agents::search_path::settled() => {}
            () = stop.cancelled() => return End::Stopped,
        }
        self.run_line(run.id, line, Path::new(&folder), log, stop)
            .await
    }

    /// The shell, its arguments and its environment for `line`.
    fn command_line(&self, run_id: AutomationRunId, line: &str) -> io::Result<Command> {
        let shell = crate::actions::command_shell()?;
        let mut extras: Vec<(OsString, OsString)> = vec![
            ("OT_COMMAND_RUN_ID".into(), run_id.to_string().into()),
            ("OT_EVENT_FILE".into(), self.command_event(run_id).into()),
            ("SHELL".into(), shell.clone().into()),
        ];
        let hooks = self.config.hooks.as_ref();
        if let Some(hooks) = hooks {
            // `ot step` must reach this otd, not one on the default data folder.
            extras.push((ot_loop::SOCKET_ENV.into(), hooks.socket.clone().into()));
        }
        // Only a PATH the login shell gave is better than the one its profile files leave.
        let resolved = matches!(
            self.path.resolution().source,
            PathSource::LoginShell | PathSource::LastGood
        );
        let mut script = line.to_owned();
        if cfg!(windows) {
            // Git's shell keeps the PATH it is started with, in front of what its profile adds.
            if let Some(path) = ot_agents::search_path::current() {
                let ot = hooks.and_then(|hooks| hooks.ot_bin.parent());
                extras.push(("PATH".into(), with_folder(path, ot)));
            }
        } else if resolved
            && let Some(path) = ot_agents::search_path::current()
            && let Some(with_path) = with_path(&shell, line)
        {
            let ot = hooks.and_then(|hooks| hooks.ot_bin.parent());
            extras.push((PATH_VAR.into(), with_folder(path, ot)));
            script = with_path;
        }
        let env = child_env::current(HOST_ENV, &extras)
            .vars
            .into_iter()
            .filter(|(name, _)| !NEVER_PASSED.iter().any(|never| name == never));
        let mut command = Command::new(&shell);
        // A login shell of Git's may start in the home folder, whatever folder it is given.
        if !cfg!(windows) {
            command.arg("-l");
        }
        command.arg("-c").env_clear().envs(env);
        ot_platform::shell::script_arg(command.as_std_mut(), &script);
        Ok(command)
    }

    async fn run_line(
        &self,
        run_id: AutomationRunId,
        line: &str,
        folder: &Path,
        log: LogFile,
        stop: &CancellationToken,
    ) -> End {
        let mut command = match self.command_line(run_id, line) {
            Ok(command) => command,
            Err(err) => return End::Failed(format!("could not start: {err}")),
        };
        // One pipe for both, so the log has them in the order they were written.
        let piped = io::pipe().and_then(|(output, input)| Ok((output, input.try_clone()?, input)));
        let (output, stdout, stderr) = match piped {
            Ok(piped) => piped,
            Err(err) => return End::Failed(format!("could not start: {err}")),
        };
        command
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        Tree::prepare(command.as_std_mut());
        let spawned = command.spawn();
        // It holds the pipe's writing ends, which would keep the log from ever ending.
        drop(command);
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) => return End::Failed(format!("could not start the login shell: {err}")),
        };
        let tree = match Tree::adopt(child.id()) {
            Ok(tree) => tree,
            Err(err) => return End::Failed(format!("could not start: {err}")),
        };
        let pid = tree.pid();
        let mut guard = TreeGuard(Some(tree));
        // As the system tells it, which is what a later otd compares.
        let started_at = ot_host::process_started_at(pid).unwrap_or_else(UnixMillis::now);
        let recorded = self
            .store
            .set_command_process(run_id, pid, started_at)
            .await;
        if let Err(err) = recorded {
            tracing::warn!(%err, run = %run_id, "could not record a command's process");
        }
        let copied = match copy_to_log(output, log) {
            Ok(copied) => copied,
            Err(err) => {
                if let Some(tree) = &guard.0 {
                    stop_tree(tree, &mut child).await;
                }
                guard.0 = None;
                return End::Failed(format!("could not follow its output: {err}"));
            }
        };
        let end = tokio::select! {
            status = child.wait() => match status {
                Ok(status) => End::Exited(status),
                Err(err) => End::Failed(format!("could not wait for it: {err}")),
            },
            () = stop.cancelled() => End::Stopped,
        };
        if let Some(tree) = &guard.0
            && (!matches!(end, End::Exited(_)) || tree.is_alive())
        {
            stop_tree(tree, &mut child).await;
        }
        guard.0 = None;
        let _ = tokio::time::timeout(DRAIN_LIMIT, copied).await;
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_of_ot_comes_last_on_the_path() {
        let path = |folder| with_folder("/usr/bin:/bin".into(), folder);
        assert_eq!(path(Some(Path::new("/app"))), "/usr/bin:/bin:/app");
        // An `ot` known only by name is one the PATH already has.
        assert_eq!(path(Some(Path::new(""))), "/usr/bin:/bin");
        assert_eq!(path(None), "/usr/bin:/bin");
    }

    #[test]
    fn the_resolved_path_survives_a_profile_that_sets_its_own() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        std::fs::write(home.path().join(".bash_profile"), "export PATH=/profile\n")?;
        let line = "echo \"$PATH|${OT_COMMAND_PATH-gone}\"";
        let script = with_path(Path::new("/bin/bash"), line).unwrap_or_default();
        let out = std::process::Command::new("/bin/bash")
            .args(["-l", "-c", &script])
            .env_clear()
            .env("HOME", home.path())
            .env(PATH_VAR, "/resolved:/bin")
            .output()?;
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "/resolved:/bin|gone"
        );
        assert_eq!(with_path(Path::new("/bin/tcsh"), line), None);
        Ok(())
    }
}
