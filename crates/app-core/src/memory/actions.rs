//! The demo daemon's project actions and terminals (plan 69db36ec): the `actions.*` and
//! `terminals.*` methods of [`AppClient`](crate::client::AppClient), the same refusals the real
//! daemon makes (a taken name or shortcut, the cap of 50), and a terminal that runs nothing: it
//! prints its command line, and a test drives its output and its exit by hand.

use std::collections::HashMap;

use ot_client::domain::{
    ActionShortcut, CheckoutId, MAX_ACTIONS_PER_REPOSITORY, NewProjectAction, Patch, ProjectAction,
    ProjectActionId, ProjectActionPatch, RepositoryId, UnixMillis, clean_action_command,
    clean_action_name,
};
use ot_client::{
    Base64Bytes, Change, Conflict, TerminalEvent, TerminalExit, TerminalId, TerminalKind,
    TerminalOutput, TerminalStatus, TerminalSummary,
};
use tokio::sync::mpsc;

use super::{MemoryDaemon, State};
use crate::client::{
    ClientFailure, FailureKind, Fallible, TerminalEventStream, TerminalOutputStream,
};

/// What the demo daemon holds of actions and terminals.
#[derive(Debug, Default)]
pub(super) struct ActionState {
    actions: Vec<ProjectAction>,
    /// In start order.
    terminals: Vec<TerminalSummary>,
    scrollback: HashMap<TerminalId, Vec<u8>>,
    list_watchers: Vec<mpsc::UnboundedSender<TerminalEvent>>,
    output_watchers: Vec<(TerminalId, mpsc::UnboundedSender<TerminalOutput>)>,
    /// What the clients sent, for tests.
    inputs: Vec<(TerminalId, Vec<u8>)>,
    resizes: Vec<(TerminalId, u16, u16)>,
    /// `actions.run` calls answered, and `terminals.subscribeOutput` calls.
    runs: usize,
    output_subscriptions: usize,
    /// How long after `terminals.stop` the process ends, as the real daemon's does.
    stop_delay: std::time::Duration,
}

fn not_found(what: &str) -> ClientFailure {
    ClientFailure::new(FailureKind::NotFound, format!("{what} not found"))
}

fn invalid(message: impl ToString) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message.to_string())
}

impl ActionState {
    fn in_repository(&self, repository_id: RepositoryId) -> Vec<ProjectAction> {
        let mut list: Vec<ProjectAction> = self
            .actions
            .iter()
            .filter(|a| a.repository_id == repository_id)
            .cloned()
            .collect();
        list.sort_by_key(|a| a.sort_order);
        list
    }

    fn broadcast(&mut self, event: &TerminalEvent) {
        self.list_watchers.retain(|w| w.send(event.clone()).is_ok());
    }

    fn send_output(&mut self, id: &TerminalId, item: &TerminalOutput) {
        self.output_watchers
            .retain(|(watched, w)| watched != id || w.send(item.clone()).is_ok());
    }

    fn check_name(
        &self,
        repository_id: RepositoryId,
        name: &str,
        except: Option<ProjectActionId>,
    ) -> Fallible<String> {
        let name = clean_action_name(name).map_err(invalid)?.to_owned();
        let taken = self.actions.iter().any(|a| {
            a.repository_id == repository_id
                && Some(a.id) != except
                && a.name.to_lowercase() == name.to_lowercase()
        });
        if taken {
            return Err(ClientFailure::conflict(Conflict::ActionNameTaken { name }));
        }
        Ok(name)
    }

    fn check_shortcut(
        &self,
        repository_id: RepositoryId,
        shortcut: &ActionShortcut,
        except: Option<ProjectActionId>,
    ) -> Fallible<()> {
        match self.actions.iter().find(|a| {
            a.repository_id == repository_id
                && Some(a.id) != except
                && a.shortcut.as_ref() == Some(shortcut)
        }) {
            Some(other) => Err(ClientFailure::conflict(Conflict::ActionShortcutTaken {
                shortcut: shortcut.to_string(),
                action: other.name.clone(),
            })),
            None => Ok(()),
        }
    }

    fn start(
        &mut self,
        action: &ProjectAction,
        checkout_id: CheckoutId,
        cwd: String,
    ) -> TerminalSummary {
        let summary = TerminalSummary {
            id: TerminalId(uuid::Uuid::now_v7().to_string()),
            kind: TerminalKind::Action,
            title: action.name.clone(),
            action_id: Some(action.id),
            checkout_id: Some(checkout_id),
            command: action.command.clone(),
            cwd,
            started_at: UnixMillis::now(),
            status: TerminalStatus::Running,
            busy: true,
        };
        self.scrollback.insert(
            summary.id.clone(),
            format!("$ {}\r\n", action.command).into_bytes(),
        );
        self.terminals.push(summary.clone());
        self.broadcast(&TerminalEvent::Started {
            terminal: summary.clone(),
        });
        summary
    }

    /// A shell terminal: it prints a prompt; a test drives the rest.
    fn start_shell(&mut self, checkout_id: Option<CheckoutId>, cwd: String) -> TerminalSummary {
        let folder = if checkout_id.is_some() {
            cwd.rsplit('/').next().unwrap_or(&cwd).to_owned()
        } else {
            "~".to_owned()
        };
        let summary = TerminalSummary {
            id: TerminalId(uuid::Uuid::now_v7().to_string()),
            kind: TerminalKind::Shell,
            title: format!("zsh · {folder}"),
            action_id: None,
            checkout_id,
            command: "/bin/zsh".to_owned(),
            cwd,
            started_at: UnixMillis::now(),
            status: TerminalStatus::Running,
            busy: false,
        };
        self.scrollback
            .insert(summary.id.clone(), format!("{folder} % ").into_bytes());
        self.terminals.push(summary.clone());
        self.broadcast(&TerminalEvent::Started {
            terminal: summary.clone(),
        });
        summary
    }

    /// A running terminal becomes busy or idle, as the daemon's watcher reports it.
    fn set_busy(&mut self, id: &TerminalId, busy: bool) {
        let Some(terminal) = self.terminals.iter_mut().find(|t| t.id == *id) else {
            return;
        };
        if terminal.status != TerminalStatus::Running || terminal.busy == busy {
            return;
        }
        terminal.busy = busy;
        self.broadcast(&TerminalEvent::Busy {
            id: id.clone(),
            busy,
        });
    }

    fn remove(&mut self, id: &TerminalId) {
        self.terminals.retain(|t| t.id != *id);
        self.scrollback.remove(id);
        self.output_watchers.retain(|(watched, _)| watched != id);
        self.broadcast(&TerminalEvent::Dismissed { id: id.clone() });
    }

    fn end(&mut self, id: &TerminalId, exit: TerminalExit) -> Option<TerminalSummary> {
        let terminal = self.terminals.iter_mut().find(|t| t.id == *id)?;
        if terminal.status != TerminalStatus::Running {
            return Some(terminal.clone());
        }
        terminal.status = TerminalStatus::Exited { exit: exit.clone() };
        terminal.busy = false;
        let summary = terminal.clone();
        self.broadcast(&TerminalEvent::Exited {
            id: id.clone(),
            exit: exit.clone(),
        });
        self.send_output(id, &TerminalOutput::Exited { exit });
        self.output_watchers.retain(|(watched, _)| watched != id);
        Some(summary)
    }
}

impl MemoryDaemon {
    fn publish_actions(state: &mut State, repository_id: RepositoryId) {
        Self::publish(state, Change::ProjectActionsChanged(repository_id));
    }

    /// Save an action as another client would: the same validation and event. For test setup.
    ///
    /// # Errors
    ///
    /// What the daemon refuses: a blank or taken name, a taken shortcut, a full repository.
    pub fn add_action(
        &self,
        repository_id: RepositoryId,
        name: &str,
        command: &str,
        shortcut: Option<&str>,
    ) -> Fallible<ProjectAction> {
        let shortcut = shortcut
            .map(str::parse::<ActionShortcut>)
            .transpose()
            .map_err(invalid)?;
        self.action_create_now(NewProjectAction {
            repository_id,
            name: name.to_owned(),
            command: command.to_owned(),
            shortcut,
        })
    }

    pub(super) fn action_create_now(&self, new: NewProjectAction) -> Fallible<ProjectAction> {
        let mut state = self.state();
        let repository_id = new.repository_id;
        if !state.repositories.iter().any(|r| r.id == repository_id) {
            return Err(not_found("repository"));
        }
        let mine = state.actions_state.in_repository(repository_id);
        if mine.len() >= MAX_ACTIONS_PER_REPOSITORY {
            return Err(ClientFailure::conflict(Conflict::ActionCapReached {
                max: u32::try_from(MAX_ACTIONS_PER_REPOSITORY).unwrap_or(u32::MAX),
            }));
        }
        let name = state
            .actions_state
            .check_name(repository_id, &new.name, None)?;
        clean_action_command(&new.command).map_err(invalid)?;
        if let Some(shortcut) = &new.shortcut {
            state
                .actions_state
                .check_shortcut(repository_id, shortcut, None)?;
        }
        let now = UnixMillis::now();
        let action = ProjectAction {
            id: ProjectActionId::new_v7(),
            repository_id,
            name,
            command: new.command,
            shortcut: new.shortcut,
            sort_order: mine.last().map_or(0, |a| a.sort_order + 1),
            created_at: now,
            updated_at: now,
        };
        state.actions_state.actions.push(action.clone());
        Self::publish_actions(&mut state, repository_id);
        Ok(action)
    }

    pub(super) fn action_update_now(
        &self,
        id: ProjectActionId,
        patch: ProjectActionPatch,
    ) -> Fallible<ProjectAction> {
        let mut state = self.state();
        let current = state
            .actions_state
            .actions
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or_else(|| not_found("action"))?;
        let repository_id = current.repository_id;
        let mut next = current;
        if let Some(name) = &patch.name {
            next.name = state
                .actions_state
                .check_name(repository_id, name, Some(id))?;
        }
        if let Some(command) = patch.command {
            clean_action_command(&command).map_err(invalid)?;
            next.command = command;
        }
        match patch.shortcut {
            Patch::Keep => {}
            Patch::Clear => next.shortcut = None,
            Patch::Set(shortcut) => {
                state
                    .actions_state
                    .check_shortcut(repository_id, &shortcut, Some(id))?;
                next.shortcut = Some(shortcut);
            }
        }
        next.updated_at = UnixMillis::now();
        if let Some(slot) = state.actions_state.actions.iter_mut().find(|a| a.id == id) {
            *slot = next.clone();
        }
        Self::publish_actions(&mut state, repository_id);
        Ok(next)
    }

    pub(super) fn action_delete_now(&self, id: ProjectActionId) -> Fallible<()> {
        let mut state = self.state();
        let repository_id = state
            .actions_state
            .actions
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.repository_id)
            .ok_or_else(|| not_found("action"))?;
        state.actions_state.actions.retain(|a| a.id != id);
        Self::publish_actions(&mut state, repository_id);
        Ok(())
    }

    pub(super) fn action_reorder_now(
        &self,
        repository_id: RepositoryId,
        ids: &[ProjectActionId],
    ) -> Fallible<Vec<ProjectAction>> {
        let mut state = self.state();
        let mut order: Vec<ProjectActionId> = Vec::new();
        for id in ids {
            if state
                .actions_state
                .actions
                .iter()
                .any(|a| a.id == *id && a.repository_id == repository_id)
                && !order.contains(id)
            {
                order.push(*id);
            }
        }
        for action in state.actions_state.in_repository(repository_id) {
            if !order.contains(&action.id) {
                order.push(action.id);
            }
        }
        for (at, id) in order.iter().enumerate() {
            if let Some(action) = state.actions_state.actions.iter_mut().find(|a| a.id == *id) {
                action.sort_order = i64::try_from(at).unwrap_or(i64::MAX);
            }
        }
        Self::publish_actions(&mut state, repository_id);
        Ok(state.actions_state.in_repository(repository_id))
    }

    pub(super) fn actions_list_now(&self, repository_id: RepositoryId) -> Vec<ProjectAction> {
        self.state().actions_state.in_repository(repository_id)
    }

    pub(super) fn action_run_now(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
    ) -> Fallible<TerminalSummary> {
        // The chat composer's checkouts and the repositories screen's are kept apart in the fake.
        let chat_checkouts = self.checkouts_now();
        let mut state = self.state();
        let action = state
            .actions_state
            .actions
            .iter()
            .find(|a| a.id == action_id)
            .cloned()
            .ok_or_else(|| not_found("action"))?;
        let checkout = chat_checkouts
            .iter()
            .chain(state.checkouts.iter())
            .find(|c| c.id == checkout_id && c.repository_id == action.repository_id)
            .cloned()
            .ok_or_else(|| not_found("checkout"))?;
        state.actions_state.runs += 1;
        let existing = state
            .actions_state
            .terminals
            .iter()
            .find(|t| t.action_id == Some(action_id) && t.checkout_id == Some(checkout_id))
            .cloned();
        if let Some(existing) = existing {
            if existing.status == TerminalStatus::Running {
                return Ok(existing);
            }
            state.actions_state.remove(&existing.id);
        }
        Ok(state
            .actions_state
            .start(&action, checkout_id, checkout.path))
    }

    /// `terminals.open`: always a new shell, at most [`ot_client::MAX_RUNNING_SHELLS`] running.
    pub(super) fn terminal_open_now(
        &self,
        checkout_id: Option<CheckoutId>,
    ) -> Fallible<TerminalSummary> {
        let chat_checkouts = self.checkouts_now();
        let mut state = self.state();
        let cwd = match checkout_id {
            Some(id) => chat_checkouts
                .iter()
                .chain(state.checkouts.iter())
                .find(|c| c.id == id)
                .map(|c| c.path.clone())
                .ok_or_else(|| not_found("checkout"))?,
            None => "/Users/demo".to_owned(),
        };
        let running = state
            .actions_state
            .terminals
            .iter()
            .filter(|t| t.kind == TerminalKind::Shell && t.status == TerminalStatus::Running)
            .count();
        if running >= ot_client::MAX_RUNNING_SHELLS {
            return Err(invalid(format!(
                "{} terminals are already running; close one to open another",
                ot_client::MAX_RUNNING_SHELLS
            )));
        }
        Ok(state.actions_state.start_shell(checkout_id, cwd))
    }

    /// A shell exits as the real daemon handles it: a clean exit is dismissed, a failure stays.
    pub fn shell_exit(&self, id: &TerminalId, exit: TerminalExit) {
        let mut state = self.state();
        let success = exit.success();
        state.actions_state.end(id, exit);
        if success {
            state.actions_state.remove(id);
        }
    }

    pub(super) fn terminal_restart_now(&self, id: &TerminalId) -> Fallible<TerminalSummary> {
        let mut state = self.state();
        let old = state
            .actions_state
            .terminals
            .iter()
            .find(|t| t.id == *id)
            .cloned()
            .ok_or_else(|| not_found("terminal"))?;
        if old.kind == TerminalKind::Shell {
            state
                .actions_state
                .end(id, TerminalExit::Signal("Hangup".to_owned()));
            state.actions_state.remove(id);
            return Ok(state.actions_state.start_shell(old.checkout_id, old.cwd));
        }
        let action = old
            .action_id
            .and_then(|id| state.actions_state.actions.iter().find(|a| a.id == id))
            .cloned()
            .ok_or_else(|| not_found("action"))?;
        let checkout_id = old.checkout_id.ok_or_else(|| not_found("checkout"))?;
        state
            .actions_state
            .end(id, TerminalExit::Signal("Terminated".to_owned()));
        state.actions_state.remove(id);
        Ok(state.actions_state.start(&action, checkout_id, old.cwd))
    }

    pub(super) fn terminal_input_now(&self, id: &TerminalId, data: Vec<u8>) -> Fallible<()> {
        let mut state = self.state();
        let running = state
            .actions_state
            .terminals
            .iter()
            .find(|t| t.id == *id)
            .ok_or_else(|| not_found("terminal"))?
            .status
            == TerminalStatus::Running;
        if !running {
            return Err(invalid("the terminal has ended"));
        }
        state.actions_state.inputs.push((id.clone(), data));
        Ok(())
    }

    pub(super) fn terminal_resize_now(
        &self,
        id: &TerminalId,
        rows: u16,
        cols: u16,
    ) -> Fallible<()> {
        let mut state = self.state();
        if !state.actions_state.terminals.iter().any(|t| t.id == *id) {
            return Err(not_found("terminal"));
        }
        state.actions_state.resizes.push((id.clone(), rows, cols));
        Ok(())
    }

    /// As the real daemon: it answers at once with the terminal still running, and the process
    /// ends after [`set_stop_delay`](Self::set_stop_delay) (plan a80e5bd0). Needs a tokio runtime.
    pub(super) fn terminal_stop_now(&self, id: &TerminalId) -> Fallible<TerminalSummary> {
        let (summary, delay) = {
            let state = self.state();
            let summary = state
                .actions_state
                .terminals
                .iter()
                .find(|t| t.id == *id)
                .cloned()
                .ok_or_else(|| not_found("terminal"))?;
            (summary, state.actions_state.stop_delay)
        };
        if summary.status == TerminalStatus::Running {
            let daemon = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                daemon
                    .state()
                    .actions_state
                    .end(&id, TerminalExit::Signal("Terminated".to_owned()));
            });
        }
        Ok(summary)
    }

    pub(super) fn terminal_dismiss_now(&self, id: &TerminalId) -> Fallible<()> {
        let mut state = self.state();
        if !state.actions_state.terminals.iter().any(|t| t.id == *id) {
            return Err(not_found("terminal"));
        }
        state
            .actions_state
            .end(id, TerminalExit::Signal("Terminated".to_owned()));
        state.actions_state.remove(id);
        Ok(())
    }

    pub(super) fn subscribe_terminals_now(&self) -> TerminalEventStream {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state().actions_state.list_watchers.push(tx);
        rx
    }

    pub(super) fn subscribe_terminal_output_now(
        &self,
        id: &TerminalId,
    ) -> Fallible<TerminalOutputStream> {
        let mut state = self.state();
        let terminal = state
            .actions_state
            .terminals
            .iter()
            .find(|t| t.id == *id)
            .cloned()
            .ok_or_else(|| not_found("terminal"))?;
        state.actions_state.output_subscriptions += 1;
        let (tx, rx) = mpsc::unbounded_channel();
        let snapshot = state
            .actions_state
            .scrollback
            .get(id)
            .cloned()
            .unwrap_or_default();
        let _ = tx.send(TerminalOutput::Snapshot {
            data: Base64Bytes(snapshot),
            start: Some(0),
        });
        match terminal.status {
            TerminalStatus::Exited { exit } => {
                let _ = tx.send(TerminalOutput::Exited { exit });
            }
            TerminalStatus::Running => state.actions_state.output_watchers.push((id.clone(), tx)),
        }
        Ok(rx)
    }

    /// End the live streams (the daemon went unreachable).
    pub(super) fn drop_action_watchers(&self) {
        let mut state = self.state();
        state.actions_state.list_watchers.clear();
        state.actions_state.output_watchers.clear();
    }

    // ----- for tests -----

    /// How long a stopped terminal takes to end (none by default), so a test can see "Stopping…".
    pub fn set_stop_delay(&self, delay: std::time::Duration) {
        self.state().actions_state.stop_delay = delay;
    }

    /// Every terminal, in start order.
    #[must_use]
    pub fn terminals_now(&self) -> Vec<TerminalSummary> {
        self.state().actions_state.terminals.clone()
    }

    /// Append output to a running terminal, as its process printing would.
    pub fn terminal_print(&self, id: &TerminalId, bytes: &[u8]) {
        let mut state = self.state();
        if let Some(scrollback) = state.actions_state.scrollback.get_mut(id) {
            scrollback.extend_from_slice(bytes);
        }
        state.actions_state.send_output(
            id,
            &TerminalOutput::Data {
                data: Base64Bytes(bytes.to_vec()),
            },
        );
    }

    /// Send a watcher a fresh snapshot of the scrollback, as a client that fell behind gets.
    pub fn terminal_resnapshot(&self, id: &TerminalId) {
        let mut state = self.state();
        let data = state
            .actions_state
            .scrollback
            .get(id)
            .cloned()
            .unwrap_or_default();
        state.actions_state.send_output(
            id,
            &TerminalOutput::Snapshot {
                data: Base64Bytes(data),
                start: Some(0),
            },
        );
    }

    /// Send a watcher a snapshot of `data` that begins at offset `start` of the terminal's output,
    /// as a daemon that dropped the front of its scrollback (or a client that missed a stretch)
    /// would.
    pub fn terminal_snapshot_at(&self, id: &TerminalId, start: u64, data: &[u8]) {
        self.state().actions_state.send_output(
            id,
            &TerminalOutput::Snapshot {
                data: Base64Bytes(data.to_vec()),
                start: Some(start),
            },
        );
    }

    /// Run an action as another client (`ot`, another window) would: the same answer as
    /// `actions.run`.
    ///
    /// # Errors
    ///
    /// `NotFound` for an action or a checkout of its repository that does not exist.
    pub fn run_action_elsewhere(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
    ) -> Fallible<TerminalSummary> {
        self.action_run_now(action_id, checkout_id)
    }

    /// A running terminal becomes busy (a foreground job holds it) or idle, with the event the
    /// daemon sends.
    pub fn terminal_busy(&self, id: &TerminalId, busy: bool) {
        self.state().actions_state.set_busy(id, busy);
    }

    /// End a running terminal's process with `exit`.
    pub fn terminal_exit(&self, id: &TerminalId, exit: TerminalExit) {
        self.state().actions_state.end(id, exit);
    }

    /// What clients typed into terminals, in order.
    #[must_use]
    pub fn terminal_inputs(&self) -> Vec<(TerminalId, Vec<u8>)> {
        self.state().actions_state.inputs.clone()
    }

    /// The sizes clients asked for, in order.
    #[must_use]
    pub fn terminal_resizes(&self) -> Vec<(TerminalId, u16, u16)> {
        self.state().actions_state.resizes.clone()
    }

    /// How many actions a repository holds.
    #[must_use]
    pub fn actions_len(&self, repository_id: RepositoryId) -> usize {
        self.state()
            .actions_state
            .in_repository(repository_id)
            .len()
    }

    /// `actions.run` calls answered.
    #[must_use]
    pub fn action_runs(&self) -> usize {
        self.state().actions_state.runs
    }

    /// `terminals.subscribeOutput` calls answered.
    #[must_use]
    pub fn terminal_output_subscriptions(&self) -> usize {
        self.state().actions_state.output_subscriptions
    }

    /// An action as the daemon holds it now.
    #[must_use]
    pub fn action_now(&self, id: ProjectActionId) -> Option<ProjectAction> {
        self.state()
            .actions_state
            .actions
            .iter()
            .find(|a| a.id == id)
            .cloned()
    }
}
