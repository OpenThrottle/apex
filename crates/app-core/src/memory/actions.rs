//! The demo daemon's project actions and terminals (plan 69db36ec): the `actions.*` and
//! `terminals.*` methods of [`AppClient`](crate::client::AppClient), the same refusals the real
//! daemon makes (a taken name or shortcut, the cap of 50), and a terminal that runs nothing: it
//! prints its command line, and a test drives its output and its exit by hand.

use std::collections::HashMap;

use ot_client::domain::{
    ActionShortcut, ActionSuggestion, ChatId, CheckoutId, MAX_ACTIONS_PER_REPOSITORY,
    NewProjectAction, Patch, ProjectAction, ProjectActionId, ProjectActionPatch, ProjectConfig,
    RepositoryId, SharedActionApproval, SharedActionInfo, UnixMillis, clean_action_command,
    clean_action_name, clean_preview_url,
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
    /// The terminals `terminals.clear` cleared, in order.
    clears: Vec<TerminalId>,
    /// `actions.run` calls answered, and `terminals.subscribeOutput` calls.
    runs: usize,
    output_subscriptions: usize,
    /// The `from` of each `terminals.subscribeOutput` call, in order.
    output_from: Vec<Option<u64>>,
    /// How long after `terminals.stop` the process ends, as the real daemon's does.
    stop_delay: std::time::Duration,
    /// `terminals.stop` fails with this message, as when the daemon cannot signal the process.
    stop_refusal: Option<String>,
    /// Refuse terminals and runs as the daemon does a paired device without the scope.
    no_terminal_scope: bool,
    /// How many times the terminal list's stream was asked for.
    list_subscriptions: usize,
    /// `terminals.foreground` fails, so a test can see the app ask anyway.
    foreground_fails: bool,
    /// `terminals.foreground` calls answered, in order.
    foreground_checks: Vec<TerminalId>,
    /// What `actions.suggest` answers per repository, as if read from its `package.json`.
    suggestions: HashMap<RepositoryId, Vec<ActionSuggestion>>,
    /// `actions.suggest` fails with this message, as when the file cannot be read.
    suggestions_refusal: Option<String>,
    /// Each repository's `.openthrottle/project.json`, as read now.
    configs: HashMap<RepositoryId, ProjectConfig>,
    /// What the user decided about a shared action, by repository and lower-case name.
    shared: HashMap<(RepositoryId, String), SharedState>,
    /// The thread each `actions.run` named, in order.
    run_chats: Vec<Option<ChatId>>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SharedState {
    pub(super) approved: Option<String>,
    pub(super) hidden: bool,
    shortcut: Option<ActionShortcut>,
}

/// A regex the app escaped to search literally, as the text it matches: `\x` is `x`. The demo
/// daemon has no regex engine; the app only ever sends escaped literals.
fn unescape(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.extend(chars.next());
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` as chars, lower-cased one for one when the search ignores case.
fn fold(text: &str, case_sensitive: bool) -> Vec<char> {
    text.chars()
        .map(|c| {
            if case_sensitive {
                c
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        })
        .collect()
}

fn not_found(what: &str) -> ClientFailure {
    ClientFailure::new(FailureKind::NotFound, format!("{what} not found"))
}

fn invalid(message: impl ToString) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message.to_string())
}

impl ActionState {
    /// What the repository's `project.json` gives for new worktrees.
    pub(super) fn worktree_defaults(
        &self,
        repository_id: RepositoryId,
    ) -> ot_client::domain::ProjectWorktreeDefaults {
        self.configs
            .get(&repository_id)
            .map(|config| config.worktree)
            .unwrap_or_default()
    }

    /// The repository's `project.json`, when it has one.
    pub(super) fn config(
        &self,
        repository_id: RepositoryId,
    ) -> Option<&ot_client::domain::ProjectConfig> {
        self.configs.get(&repository_id)
    }

    /// The default thread mode each repository's `project.json` gives.
    pub(super) fn file_thread_modes(&self) -> Vec<ot_client::domain::RepositoryThreadMode> {
        self.configs
            .iter()
            .filter_map(|(repository_id, config)| {
                Some(ot_client::domain::RepositoryThreadMode {
                    repository_id: *repository_id,
                    mode: config.default_thread_mode?,
                    from_project: false,
                })
            })
            .collect()
    }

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

    /// The user's own, then the file's that none of them replaces.
    fn merged(&self, repository_id: RepositoryId) -> Vec<ProjectAction> {
        let mut list = self.in_repository(repository_id);
        let own = list.len();
        let config = self.configs.get(&repository_id);
        for action in config.map_or(&[][..], |c| c.actions.as_slice()) {
            if list[..own]
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(&action.name))
            {
                continue;
            }
            let state = self
                .shared
                .get(&(repository_id, action.name.to_ascii_lowercase()))
                .cloned()
                .unwrap_or_default();
            // Everything but the name, as the real hash covers.
            let hash = format!(
                "{}|{}|{}|{:?}|{}",
                action.command,
                action.run_on_settle,
                action.stop_on_settle,
                action.preview_url,
                action.open_preview
            );
            list.push(ProjectAction {
                id: ProjectActionId::shared(repository_id, &action.name),
                repository_id,
                name: action.name.clone(),
                command: action.command.clone(),
                shortcut: state.shortcut,
                run_on_settle: action.run_on_settle,
                stop_on_settle: action.stop_on_settle,
                preview_url: action.preview_url.clone(),
                open_preview: action.open_preview,
                shared: Some(SharedActionInfo {
                    approval: match state.approved {
                        None => SharedActionApproval::Unapproved,
                        Some(approved) if approved == hash => SharedActionApproval::Approved,
                        Some(_) => SharedActionApproval::Changed,
                    },
                    hash,
                    hidden: state.hidden,
                }),
                sort_order: i64::try_from(list.len()).unwrap_or(i64::MAX),
                created_at: UnixMillis(0),
                updated_at: UnixMillis(0),
            });
        }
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
        match self
            .merged(repository_id)
            .iter()
            .find(|a| Some(a.id) != except && a.shortcut.as_ref() == Some(shortcut))
        {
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
        chat_id: Option<ChatId>,
        cwd: String,
    ) -> TerminalSummary {
        let summary = TerminalSummary {
            id: TerminalId(uuid::Uuid::now_v7().to_string()),
            kind: TerminalKind::Action,
            title: action.name.clone(),
            action_id: Some(action.id),
            checkout_id: Some(checkout_id),
            chat_id,
            command: action.command.clone(),
            cwd,
            started_at: UnixMillis::now(),
            status: TerminalStatus::Running,
            busy: true,
            program: None,
            urls: Vec::new(),
            preview_url: action.preview_url.clone(),
            preview_ready: false,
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
    fn start_shell(
        &mut self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
        cwd: String,
    ) -> TerminalSummary {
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
            chat_id,
            command: "/bin/zsh".to_owned(),
            cwd,
            started_at: UnixMillis::now(),
            status: TerminalStatus::Running,
            busy: false,
            program: None,
            urls: Vec::new(),
            preview_url: None,
            preview_ready: false,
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

    /// A running terminal's title or foreground program changes, as the daemon's watcher reports
    /// it.
    fn set_title(&mut self, id: &TerminalId, title: &str, program: Option<&str>) {
        let Some(terminal) = self.terminals.iter_mut().find(|t| t.id == *id) else {
            return;
        };
        if terminal.status != TerminalStatus::Running
            || (terminal.title == title && terminal.program.as_deref() == program)
        {
            return;
        }
        title.clone_into(&mut terminal.title);
        terminal.program = program.map(str::to_owned);
        self.broadcast(&TerminalEvent::Retitled {
            id: id.clone(),
            title: title.to_owned(),
            program: program.map(str::to_owned),
        });
    }

    /// A running terminal printed a new local URL, as the daemon's watcher reports it.
    fn set_urls(&mut self, id: &TerminalId, urls: &[&str]) {
        let Some(terminal) = self.terminals.iter_mut().find(|t| t.id == *id) else {
            return;
        };
        if terminal.status != TerminalStatus::Running || terminal.urls == urls {
            return;
        }
        terminal.urls = urls.iter().map(|u| (*u).to_owned()).collect();
        let urls = terminal.urls.clone();
        self.broadcast(&TerminalEvent::Urls {
            id: id.clone(),
            urls,
        });
    }

    /// An action's preview URL answered, or was given up on, as the daemon's probe reports it.
    fn set_preview(&mut self, id: &TerminalId, ready: bool) {
        let Some(terminal) = self.terminals.iter_mut().find(|t| t.id == *id) else {
            return;
        };
        terminal.preview_ready = ready;
        self.broadcast(&TerminalEvent::Preview {
            id: id.clone(),
            ready,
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
        terminal.urls.clear();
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

fn method_not_found() -> ClientFailure {
    ClientFailure::new(FailureKind::MethodNotFound, "Method not found")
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
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        })
    }

    /// Save an action that opens `url` by itself once it answers. For test setup.
    ///
    /// # Errors
    ///
    /// As [`Self::add_action`].
    pub fn add_preview_action(
        &self,
        repository_id: RepositoryId,
        name: &str,
        url: &str,
    ) -> Fallible<ProjectAction> {
        self.action_create_now(NewProjectAction {
            repository_id,
            name: name.to_owned(),
            command: "pnpm dev".to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: Some(url.to_owned()),
            open_preview: true,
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
        let preview_url = new
            .preview_url
            .as_deref()
            .map(clean_preview_url)
            .transpose()
            .map_err(invalid)?
            .map(str::to_owned);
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
            run_on_settle: new.run_on_settle,
            stop_on_settle: new.stop_on_settle,
            preview_url,
            open_preview: new.open_preview,
            shared: None,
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
        next.run_on_settle = patch.run_on_settle.unwrap_or(next.run_on_settle);
        next.stop_on_settle = patch.stop_on_settle.unwrap_or(next.stop_on_settle);
        next.open_preview = patch.open_preview.unwrap_or(next.open_preview);
        match patch.preview_url {
            Patch::Keep => {}
            Patch::Clear => next.preview_url = None,
            Patch::Set(url) => {
                next.preview_url = Some(clean_preview_url(&url).map_err(invalid)?.to_owned());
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
        Ok(state.actions_state.merged(repository_id))
    }

    pub(super) fn actions_list_now(&self, repository_id: RepositoryId) -> Vec<ProjectAction> {
        self.state().actions_state.merged(repository_id)
    }

    /// What the repository's `.openthrottle/project.json` holds from now on. Tells nobody, as an
    /// edit of the file does not. For test setup.
    pub fn set_project_config(&self, repository_id: RepositoryId, config: ProjectConfig) {
        self.state()
            .actions_state
            .configs
            .insert(repository_id, config);
    }

    /// One of the user's own actions as it is saved.
    #[must_use]
    pub fn project_action(&self, id: ProjectActionId) -> Option<ProjectAction> {
        let state = self.state();
        state
            .actions_state
            .actions
            .iter()
            .find(|a| a.id == id)
            .cloned()
    }

    /// The thread each `actions.run` answered named, in order.
    #[must_use]
    pub fn action_run_chats(&self) -> Vec<Option<ChatId>> {
        self.state().actions_state.run_chats.clone()
    }

    pub(super) fn project_config_now(&self, repository_id: RepositoryId) -> ProjectConfig {
        self.state()
            .actions_state
            .configs
            .get(&repository_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn shared_approve_now(
        &self,
        repository_id: RepositoryId,
        name: &str,
        hash: String,
    ) -> Fallible<Vec<ProjectAction>> {
        let now = self
            .actions_list_now(repository_id)
            .into_iter()
            .find(|a| a.name.eq_ignore_ascii_case(name))
            .and_then(|a| a.shared)
            .ok_or_else(|| not_found("shared action"))?;
        if now.hash != hash {
            return Err(invalid("the action changed, review it again"));
        }
        self.shared_decide_now(repository_id, name, |state| state.approved = Some(hash))
    }

    pub(super) fn shared_shortcut_now(
        &self,
        repository_id: RepositoryId,
        name: &str,
        shortcut: Option<ActionShortcut>,
    ) -> Fallible<Vec<ProjectAction>> {
        if let Some(shortcut) = &shortcut {
            self.state().actions_state.check_shortcut(
                repository_id,
                shortcut,
                Some(ProjectActionId::shared(repository_id, name)),
            )?;
        }
        self.shared_decide_now(repository_id, name, |state| state.shortcut = shortcut)
    }

    /// Change what the user decided about a shared action, and answer the list.
    pub(super) fn shared_decide_now(
        &self,
        repository_id: RepositoryId,
        name: &str,
        change: impl FnOnce(&mut SharedState),
    ) -> Fallible<Vec<ProjectAction>> {
        let mut state = self.state();
        change(
            state
                .actions_state
                .shared
                .entry((repository_id, name.to_ascii_lowercase()))
                .or_default(),
        );
        Self::publish_actions(&mut state, repository_id);
        Ok(state.actions_state.merged(repository_id))
    }

    pub(super) fn actions_suggest_now(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Vec<ActionSuggestion>, String> {
        let state = self.state();
        if let Some(message) = &state.actions_state.suggestions_refusal {
            return Err(message.clone());
        }
        Ok(state
            .actions_state
            .suggestions
            .get(&repository_id)
            .cloned()
            .unwrap_or_default())
    }

    /// Fail `actions.suggest` with `message` from now on; `None` answers again.
    pub fn refuse_action_suggestions(&self, message: Option<&str>) {
        self.state().actions_state.suggestions_refusal = message.map(str::to_owned);
    }

    /// What `actions.suggest` answers for a repository from now on, as if its `package.json`
    /// held these scripts. For test setup.
    pub fn set_action_suggestions(
        &self,
        repository_id: RepositoryId,
        suggestions: Vec<ActionSuggestion>,
    ) {
        self.state()
            .actions_state
            .suggestions
            .insert(repository_id, suggestions);
    }

    pub(super) fn action_run_now(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> Fallible<TerminalSummary> {
        // The chat composer's checkouts and the repositories screen's are kept apart in the fake.
        let chat_checkouts = self.checkouts_now();
        let mut state = self.state();
        let repositories: Vec<RepositoryId> = state.repositories.iter().map(|r| r.id).collect();
        let action = repositories
            .into_iter()
            .flat_map(|id| state.actions_state.merged(id))
            .find(|a| a.id == action_id)
            .ok_or_else(|| not_found("action"))?;
        if let Some(shared) = &action.shared
            && shared.approval != SharedActionApproval::Approved
        {
            return Err(ClientFailure::conflict(Conflict::SharedActionNotApproved {
                name: action.name.clone(),
                changed: shared.approval == SharedActionApproval::Changed,
            }));
        }
        let checkout = chat_checkouts
            .iter()
            .chain(state.checkouts.iter())
            .find(|c| c.id == checkout_id && c.repository_id == action.repository_id)
            .cloned()
            .ok_or_else(|| not_found("checkout"))?;
        state.actions_state.runs += 1;
        state.actions_state.run_chats.push(chat_id);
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
            .start(&action, checkout_id, chat_id, checkout.path))
    }

    /// `terminals.open`: always a new shell, at most [`ot_client::MAX_RUNNING_SHELLS`] running.
    pub(super) fn terminal_open_now(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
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
        Ok(state.actions_state.start_shell(checkout_id, chat_id, cwd))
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
            return Ok(state
                .actions_state
                .start_shell(old.checkout_id, old.chat_id, old.cwd));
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
        Ok(state
            .actions_state
            .start(&action, checkout_id, old.chat_id, old.cwd))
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

    /// A plain substring search over the scrollback's lines (the real daemon takes a regex; this
    /// one reads an escaped literal): the same wire shape, with `line` counted from the first line
    /// printed.
    pub(super) fn terminal_search_now(
        &self,
        id: &TerminalId,
        query: &str,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> Fallible<ot_client::TerminalSearchResult> {
        let state = self.state();
        if !state.actions_state.terminals.iter().any(|t| t.id == *id) {
            return Err(not_found("terminal"));
        }
        let printed = state
            .actions_state
            .scrollback
            .get(id)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default();
        let lines: Vec<&str> = printed
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .collect();
        let cap = max_matches
            .unwrap_or(ot_client::TERMINAL_SEARCH_MAX_MATCHES)
            .min(ot_client::TERMINAL_SEARCH_MAX_MATCHES) as usize;
        let needle: Vec<char> = fold(&unescape(query), case_sensitive);
        let mut result = ot_client::TerminalSearchResult {
            total_lines: u32::try_from(lines.len()).unwrap_or(u32::MAX),
            ..ot_client::TerminalSearchResult::default()
        };
        if needle.is_empty() {
            return Ok(result);
        }
        'lines: for (n, line) in lines.iter().enumerate() {
            let hay: Vec<char> = fold(line, case_sensitive);
            let chars: Vec<char> = line.chars().collect();
            let mut from = 0;
            while from + needle.len() <= hay.len() {
                if hay[from..from + needle.len()] == needle[..] {
                    if result.matches.len() == cap {
                        result.truncated = true;
                        break 'lines;
                    }
                    let line_no = u32::try_from(n).unwrap_or(u32::MAX);
                    let end = from + needle.len() - 1;
                    result.matches.push(ot_client::TerminalSearchMatch {
                        start_line: line_no,
                        start_col: u16::try_from(from).unwrap_or(u16::MAX),
                        end_line: line_no,
                        end_col: u16::try_from(end).unwrap_or(u16::MAX),
                        text: chars[from..=end].iter().collect(),
                        line_text: line.trim_end().to_owned(),
                    });
                    from += needle.len();
                } else {
                    from += 1;
                }
            }
        }
        Ok(result)
    }

    /// As the real daemon: a running terminal's output is dropped and every watcher gets the
    /// cleared screen (here: nothing) as a replacing snapshot.
    pub(super) fn terminal_clear_now(&self, id: &TerminalId) -> Fallible<()> {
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
            return Err(invalid("the terminal has exited"));
        }
        state.actions_state.clears.push(id.clone());
        let end = state
            .actions_state
            .scrollback
            .get_mut(id)
            .map_or(0, |scrollback| std::mem::take(scrollback).len() as u64);
        state.actions_state.send_output(
            id,
            &TerminalOutput::Snapshot {
                data: Base64Bytes(Vec::new()),
                start: None,
                end: Some(end),
                replace: true,
            },
        );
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
            if let Some(message) = &state.actions_state.stop_refusal {
                return Err(invalid(message));
            }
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

    /// As the real daemon: a running shell is busy while a job other than the shell, tmux or
    /// screen holds its foreground, named by the program the watcher reported.
    pub(super) fn terminal_foreground_now(
        &self,
        id: &TerminalId,
    ) -> Fallible<ot_client::TerminalForeground> {
        let mut state = self.state();
        let terminal = state
            .actions_state
            .terminals
            .iter()
            .find(|t| t.id == *id)
            .cloned()
            .ok_or_else(|| not_found("terminal"))?;
        state.actions_state.foreground_checks.push(id.clone());
        if state.actions_state.foreground_fails {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "the foreground could not be read",
            ));
        }
        let ignored = terminal
            .program
            .as_deref()
            .is_some_and(|p| ot_client::TERMINAL_FOREGROUND_IGNORED.contains(&p));
        let busy = terminal.kind == TerminalKind::Shell
            && terminal.status == TerminalStatus::Running
            && terminal.busy
            && !ignored;
        Ok(ot_client::TerminalForeground {
            busy,
            process: terminal.program.filter(|_| busy),
        })
    }

    pub(super) fn subscribe_terminals_now(&self) -> Fallible<TerminalEventStream> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut state = self.state();
        state.actions_state.list_subscriptions += 1;
        if state.actions_state.no_terminal_scope {
            return Err(method_not_found());
        }
        state.actions_state.list_watchers.push(tx);
        Ok(rx)
    }

    /// Refuse a call that needs the `terminal` scope while the device does not hold it.
    pub(super) fn terminal_scope(&self) -> Fallible<()> {
        if self.state().actions_state.no_terminal_scope {
            return Err(method_not_found());
        }
        Ok(())
    }

    pub(super) fn subscribe_terminal_output_now(
        &self,
        id: &TerminalId,
        from: Option<u64>,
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
        state.actions_state.output_from.push(from);
        // As the daemon does (plan 01a2445b): what follows `from` when it says one, else the
        // screen with how much was printed. Here the "rendering" is the output itself.
        let end = snapshot.len() as u64;
        let raw = from.filter(|f| *f <= end);
        let data = raw.map_or(snapshot.clone(), |f| {
            snapshot[usize::try_from(f).unwrap_or(usize::MAX)..].to_vec()
        });
        let _ = tx.send(TerminalOutput::Snapshot {
            data: Base64Bytes(data),
            start: raw,
            end: Some(end),
            replace: false,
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

    /// Make `terminals.stop` fail with `message` (`None` stops again), the terminal left running.
    pub fn refuse_terminal_stop(&self, message: Option<&str>) {
        self.state().actions_state.stop_refusal = message.map(str::to_owned);
    }

    /// Answer terminals and runs as the daemon answers a paired device without the `terminal`
    /// scope: "method not found".
    pub fn set_terminal_scope(&self, held: bool) {
        self.state().actions_state.no_terminal_scope = !held;
    }

    /// How many times the terminal list's stream was asked for.
    #[must_use]
    pub fn terminal_list_subscriptions(&self) -> usize {
        self.state().actions_state.list_subscriptions
    }

    /// Make `terminals.foreground` fail (or answer again).
    pub fn set_foreground_fails(&self, fails: bool) {
        self.state().actions_state.foreground_fails = fails;
    }

    /// The terminals `terminals.foreground` was asked about, in order.
    #[must_use]
    pub fn foreground_checks(&self) -> Vec<TerminalId> {
        self.state().actions_state.foreground_checks.clone()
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
        let end = data.len() as u64;
        state.actions_state.send_output(
            id,
            &TerminalOutput::Snapshot {
                data: Base64Bytes(data),
                start: None,
                end: Some(end),
                replace: false,
            },
        );
    }

    /// Send a watcher a rendered snapshot of `data` taken when the terminal had printed `end`
    /// bytes, as a daemon whose terminal printed while the client was away would (plan 01a2445b).
    pub fn terminal_rendered_snapshot(&self, id: &TerminalId, end: u64, data: &[u8]) {
        self.state().actions_state.send_output(
            id,
            &TerminalOutput::Snapshot {
                data: Base64Bytes(data.to_vec()),
                start: None,
                end: Some(end),
                replace: false,
            },
        );
    }

    /// Send a watcher a raw snapshot of `data` that begins at offset `start` of the terminal's
    /// output, as an older daemon (before plan 01a2445b) that dropped the front of its scrollback
    /// (or a client that missed a stretch) would.
    pub fn terminal_snapshot_at(&self, id: &TerminalId, start: u64, data: &[u8]) {
        self.state().actions_state.send_output(
            id,
            &TerminalOutput::Snapshot {
                data: Base64Bytes(data.to_vec()),
                start: Some(start),
                end: None,
                replace: false,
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
        self.action_run_now(action_id, checkout_id, None)
    }

    /// Close a terminal as another client would: the same as `terminals.dismiss`.
    ///
    /// # Errors
    ///
    /// `NotFound` for a terminal that does not exist.
    pub fn dismiss_terminal_elsewhere(&self, id: &TerminalId) -> Fallible<()> {
        self.terminal_dismiss_now(id)
    }

    /// A running terminal becomes busy (a foreground job holds it) or idle, with the event the
    /// daemon sends.
    pub fn terminal_busy(&self, id: &TerminalId, busy: bool) {
        self.state().actions_state.set_busy(id, busy);
    }

    /// A running terminal's program sets a title, or a program takes the foreground, with the
    /// event the daemon sends.
    pub fn terminal_retitled(&self, id: &TerminalId, title: &str, program: Option<&str>) {
        self.state().actions_state.set_title(id, title, program);
    }

    /// A running terminal prints local URLs (all it has printed so far), with the event the daemon
    /// sends.
    pub fn terminal_urls(&self, id: &TerminalId, urls: &[&str]) {
        self.state().actions_state.set_urls(id, urls);
    }

    /// An action's preview URL answers (or did not in time), with the event the daemon sends.
    pub fn terminal_preview(&self, id: &TerminalId, ready: bool) {
        self.state().actions_state.set_preview(id, ready);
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

    /// The terminals clients cleared, in order.
    #[must_use]
    pub fn terminal_clears(&self) -> Vec<TerminalId> {
        self.state().actions_state.clears.clone()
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

    /// The `from` each `terminals.subscribeOutput` call sent, in order (plan 01a2445b).
    #[must_use]
    pub fn terminal_output_from(&self) -> Vec<Option<u64>> {
        self.state().actions_state.output_from.clone()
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
