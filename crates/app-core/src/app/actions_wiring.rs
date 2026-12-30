//! The app's wiring of project actions and their terminals (plan 69db36ec): which repository
//! "current" means, where an action runs, what each intent reaches, and the views built from the
//! action and terminal models. The models are [`crate::actions`] and [`crate::terminal`].

use ot_client::domain::{
    ActionShortcut, ChatId, CheckoutId, ProjectActionId, RepositoryId, SharedActionApproval,
};
use ot_client::{TerminalStatus, TerminalSummary};

use super::{App, Intent, Route};
use crate::actions::rows::{self, ActionCommand, NO_CHECKOUT_REASON, first_line};
use crate::actions::shared::{DialogStep, FILE, LOCAL_ONLY_REASON, PendingRun, SharedActionDialog};
use crate::actions::{
    self, ActionRunRowView, ActionsInput, ActionsSettings, ActionsSettingsView, ProjectConfigBlock,
    ProjectConfigInput, ProjectConfigView, SharedActionDialogView, resolve_checkout,
};
use crate::chat_prefs::WidthClass;
use crate::common::OFFLINE_REASON;
use crate::conversation::ConversationScreen;
use crate::dev_servers::DevServerRowView;
use crate::effect::Effect;
use crate::slash_commands::SlashEntry;
use crate::terminal::{Labels, TerminalPanelView, TerminalViewModel};

fn terminal_id(id: String) -> ot_client::TerminalId {
    ot_client::TerminalId(id)
}

impl App {
    /// A thread is on screen: the one open beside the chat list (wide) or over it (narrow), or
    /// a plan's chat dock.
    pub(super) fn thread_on_screen(&self) -> bool {
        if self.conversation.is_none() {
            return false;
        }
        match self.tab.stack.last() {
            Some(Route::Chat) => true,
            Some(Route::Chats) => self.width == WidthClass::Wide,
            Some(Route::Detail(_) | Route::Task { .. }) => self.conversation_plan.is_some(),
            _ => false,
        }
    }

    /// The checkouts the thread on screen works in, the working directory first; empty when no
    /// thread is on screen.
    pub(super) fn thread_targets(&self) -> Vec<CheckoutId> {
        if !self.thread_on_screen() {
            return Vec::new();
        }
        let Some(conversation) = self.conversation.as_ref() else {
            return Vec::new();
        };
        if let Some(session) = conversation.session() {
            return session.targets.iter().map(|t| t.checkout_id).collect();
        }
        if let Some(chat) = conversation.chat() {
            return chat.targets.clone();
        }
        // A thread not started yet works where its composer says.
        self.composer.targets().to_vec()
    }

    /// The repository of the thread on screen: where its first known target lives.
    pub(super) fn thread_repository(&self) -> Option<RepositoryId> {
        self.thread_targets()
            .iter()
            .find_map(|id| self.actions.checkout(*id))
            .map(|c| c.repository_id)
    }

    /// The repository "current" means for actions: the thread's, else the one selected in the
    /// sidebar (its screen is open), else none.
    pub(super) fn actions_repository(&self) -> Option<RepositoryId> {
        self.thread_repository()
            .or_else(|| match self.tab.stack.last() {
                Some(Route::Repository(id)) => Some(*id),
                _ => None,
            })
    }

    /// Where a run of one of `repository_id`'s actions goes: the thread's worktree of it, else
    /// its main checkout.
    fn repository_checkout(&self, repository_id: RepositoryId) -> Option<CheckoutId> {
        resolve_checkout(
            repository_id,
            &self.thread_targets(),
            self.actions.checkouts(),
        )
    }

    /// Ask for what the screen needs: the checkouts and the current repository's actions, and the
    /// repositories of the terminals a shown panel names.
    pub(super) fn actions_sync(&mut self) -> Vec<Effect> {
        let needs_checkouts = self.thread_on_screen()
            || matches!(self.tab.stack.last(), Some(Route::Repository(_)))
            || self.actions_settings.is_some()
            || self.terminals.is_open();
        let mut effects = if needs_checkouts {
            self.actions.want_checkouts()
        } else {
            Vec::new()
        };
        effects.extend(self.shared_actions_sync());
        let mut repositories: Vec<RepositoryId> = Vec::new();
        repositories.extend(self.actions_repository());
        repositories.extend(
            self.actions_settings
                .as_ref()
                .map(ActionsSettings::repository_id),
        );
        if self.terminals.is_open() {
            repositories.extend(self.terminals.summaries().filter_map(|t| {
                t.checkout_id
                    .and_then(|id| self.actions.checkout(id))
                    .map(|c| c.repository_id)
            }));
        }
        for repository_id in repositories {
            effects.extend(self.actions.want(repository_id));
        }
        effects
    }

    pub(super) fn actions_event(&mut self, event: actions::Event) -> Vec<Effect> {
        self.actions.update(&event);
        if let Some(effects) = self.shared_actions_event(&event) {
            return effects;
        }
        let answered = match &event {
            actions::Event::SuggestionsLoaded { repository_id, .. } => Some((*repository_id, None)),
            actions::Event::SuggestionsFailed {
                repository_id,
                failure,
            } => Some((*repository_id, Some(failure))),
            _ => None,
        };
        if let Some((repository_id, failure)) = answered {
            return self
                .actions_settings
                .as_mut()
                .filter(|s| s.repository_id() == repository_id)
                .map_or_else(Vec::new, |s| s.suggestions_answered(failure));
        }
        if let actions::Event::Written {
            repository_id,
            kind,
            outcome,
        } = &event
            && let Some(settings) = self
                .actions_settings
                .as_mut()
                .filter(|s| s.repository_id() == *repository_id)
        {
            return settings.written(*kind, outcome.as_ref().err());
        }
        Vec::new()
    }

    pub(super) fn actions_intent(&mut self, intent: Intent) -> Vec<Effect> {
        match intent {
            Intent::Actions {
                repository_id,
                input,
            } => repository_id
                .parse()
                .map_or_else(|_| Vec::new(), |id| self.actions_input(id, input)),
            Intent::RunAction { action_id } => action_id
                .parse()
                .map_or_else(|_| Vec::new(), |id| self.run_action(id)),
            Intent::RunActionShortcut { chord } => self.run_shortcut(&chord),
            Intent::ProjectConfig {
                repository_id,
                input,
            } => repository_id
                .parse()
                .map_or_else(|_| Vec::new(), |id| self.project_config_input(id, input)),
            Intent::ApproveSharedAction { hash } => {
                if self.shared_refusal().is_some() {
                    return Vec::new();
                }
                self.shared_action
                    .as_mut()
                    .map_or_else(Vec::new, |dialog| dialog.approve(&hash))
            }
            Intent::DismissSharedAction => {
                self.shared_action = None;
                Vec::new()
            }
            Intent::ToggleTerminalPanel => {
                let mut effects = self.terminals.toggle();
                effects.extend(self.first_shell());
                effects
            }
            Intent::NewTerminal => self.new_terminal(),
            Intent::OpenCommandInTerminal { command } => {
                let checkout_id = self
                    .actions_repository()
                    .and_then(|repository_id| self.repository_checkout(repository_id));
                let chat_id = self.run_thread();
                self.terminals
                    .open_shell_typing(checkout_id, chat_id, command)
            }
            Intent::StepTerminal { direction } => self.terminals.step(direction),
            Intent::CloseFocusedTerminal => self.terminals.close_focused(),
            Intent::FocusTerminal { terminal_id: id } => self.terminals.focus(&terminal_id(id)),
            Intent::TerminalInput {
                terminal_id: id,
                data,
            } => self.terminals.input(&terminal_id(id), data),
            Intent::ResizeTerminal {
                terminal_id: id,
                rows,
                cols,
            } => self.terminals.resize(&terminal_id(id), rows, cols),
            Intent::ClaimTerminalSize {
                terminal_id: id,
                rows,
                cols,
            } => self.terminals.claim_size(&terminal_id(id), rows, cols),
            Intent::ClearTerminal { terminal_id: id } => self.terminals.clear(&terminal_id(id)),
            Intent::StopTerminal { terminal_id: id } => self.terminals.stop(&terminal_id(id)),
            Intent::RestartTerminal { terminal_id: id } => self.terminals.restart(&terminal_id(id)),
            Intent::DismissTerminal { terminal_id: id } => self.terminals.dismiss(&terminal_id(id)),
            Intent::ConfirmCloseTerminal { terminal_id: id } => {
                self.terminals.confirm_close(&terminal_id(id))
            }
            Intent::CancelCloseTerminal { terminal_id: id } => {
                self.terminals.cancel_close(&terminal_id(id));
                Vec::new()
            }
            Intent::OpenTerminalSearch => self.terminals.open_search(),
            Intent::CloseTerminalSearch => {
                self.terminals.close_search();
                Vec::new()
            }
            Intent::SetTerminalSearchQuery { query } => self.terminals.set_search_query(query),
            Intent::SetTerminalSearchCaseSensitive { case_sensitive } => {
                self.terminals.set_search_case_sensitive(case_sensitive)
            }
            Intent::StepTerminalSearch { direction } => self.terminals.step_search(direction),
            _ => Vec::new(),
        }
    }

    fn actions_input(&mut self, repository_id: RepositoryId, input: ActionsInput) -> Vec<Effect> {
        if self
            .actions_settings
            .as_ref()
            .map(ActionsSettings::repository_id)
            != Some(repository_id)
        {
            self.actions_settings = Some(ActionsSettings::new(repository_id));
        }
        let mut effects = self.actions.want(repository_id);
        let list = self.actions.list(repository_id).to_vec();
        let suggestions = self.actions.suggestions(repository_id).map(<[_]>::to_vec);
        let online = self.online();
        if self.terminals.is_refused() && input.writes() {
            return effects;
        }
        if let Some(settings) = self.actions_settings.as_mut() {
            effects.extend(settings.update(input, &list, suggestions.as_deref(), online));
        }
        effects
    }

    /// Give the composer's `/` menu the actions of the thread's repository.
    pub(super) fn composer_actions_sync(&mut self) -> Vec<Effect> {
        let repository_id = self.thread_repository();
        let entries = repository_id.map_or_else(Vec::new, |id| {
            self.actions
                .offered(id)
                .map(|a| {
                    let shared = a.shared.is_some();
                    SlashEntry::action(a.id, &a.name, &first_line(&a.command), shared)
                })
                .collect()
        });
        self.composer.set_slash_actions(repository_id, entries)
    }

    /// An action picked in the composer's `/` menu: run it, take its `/word` out of the message
    /// (the rest stays), and note the run in the thread.
    pub(super) fn run_slash_action(&mut self, action_id: ProjectActionId) -> Vec<Effect> {
        let Some((name, command)) = self
            .actions
            .action(action_id)
            .map(|a| (a.name.clone(), first_line(&a.command)))
        else {
            return Vec::new();
        };
        let mut effects = self.run_action(action_id);
        let ran = effects
            .iter()
            .any(|e| matches!(e, Effect::RunProjectAction { .. }));
        // One that waits for approval is noted when it runs.
        if let Some(dialog) = self.shared_action.as_mut() {
            dialog.note_run();
        }
        if ran && let Some(conversation) = self.conversation.as_mut() {
            conversation.record_action_run(name, command);
        }
        effects.extend(self.composer.take_slash_word());
        effects
    }

    /// The thread on screen, which a run belongs to; `None` before its first message.
    pub(super) fn run_thread(&self) -> Option<ChatId> {
        self.thread_on_screen()
            .then_some(self.conversation.as_ref())
            .flatten()
            .and_then(ConversationScreen::chat_id)
    }

    /// Run an action in its repository's checkout, or say why it cannot. A shared action that is
    /// not approved as it is opens the question instead (plan 01a2bf50).
    fn run_action(&mut self, action_id: ProjectActionId) -> Vec<Effect> {
        let Some(action) = self.actions.action(action_id).cloned() else {
            return Vec::new();
        };
        let repository_id = action.repository_id;
        if let Some(reason) = self.terminals.unavailable() {
            return self.terminals.refuse(reason.to_owned());
        }
        let Some(checkout_id) = self.repository_checkout(repository_id) else {
            return self.terminals.refuse(NO_CHECKOUT_REASON.to_owned());
        };
        let chat_id = self.run_thread();
        let approved = action
            .shared
            .as_ref()
            .is_none_or(|shared| shared.approval == SharedActionApproval::Approved);
        if approved {
            return vec![Effect::RunProjectAction {
                action_id,
                checkout_id,
                chat_id,
            }];
        }
        // What it said when it was approved may still be running: that is only shown.
        let terminals: Vec<&TerminalSummary> = self.terminals.summaries().collect();
        let running = rows::terminal_of(action_id, Some(checkout_id), &terminals)
            .filter(|t| t.status == TerminalStatus::Running)
            .map(|t| t.id.clone());
        if let Some(id) = running {
            return self.terminals.show(&id);
        }
        let run = PendingRun {
            repository_id,
            action_id,
            checkout_id,
            chat_id,
            noted: false,
        };
        self.shared_action = Some(SharedActionDialog::new(run, action));
        // The file may say something else by now.
        self.actions.refresh(repository_id)
    }

    /// Open a shell where "current" points (decision 4 of plan 74423800): the thread's worktree,
    /// else the main checkout of the repository on screen, else the home folder.
    fn new_terminal(&mut self) -> Vec<Effect> {
        let checkout_id = self
            .actions_repository()
            .and_then(|repository_id| self.repository_checkout(repository_id));
        self.terminals.open_shell(checkout_id, self.run_thread())
    }

    /// Start the shell the panel owes after its toggle opened it with no terminal (plan 01a25804):
    /// at once, or when the list it was waiting for turns out empty.
    pub(super) fn first_shell(&mut self) -> Vec<Effect> {
        if self.terminals.take_first_shell() {
            self.new_terminal()
        } else {
            Vec::new()
        }
    }

    /// A chord from the UI: run the current repository's action that has it, if any.
    fn run_shortcut(&mut self, chord: &str) -> Vec<Effect> {
        let (Some(repository_id), Ok(chord)) = (
            self.actions_repository(),
            ActionShortcut::from_stored(chord),
        ) else {
            return Vec::new();
        };
        let found = self
            .actions
            .offered(repository_id)
            .find(|a| a.shortcut.as_ref() == Some(&chord))
            .map(|a| a.id);
        found.map_or_else(Vec::new, |id| self.run_action(id))
    }

    // ----- shared actions (plan 01a2bf50) -----

    /// Why the user can decide nothing about a shared action now, if so.
    fn shared_refusal(&self) -> Option<&'static str> {
        if !self.online() {
            Some(OFFLINE_REASON)
        } else if self.settings.is_remote() {
            Some(LOCAL_ONLY_REASON)
        } else {
            None
        }
    }

    /// Nothing says when the file changes: it is read again each time a thread or a repository's
    /// page comes on screen.
    fn shared_actions_sync(&mut self) -> Vec<Effect> {
        let page = match self.tab.stack.last() {
            Some(Route::Repository(id)) => Some(*id),
            _ => None,
        };
        let now = self.actions_repository().map(|repository_id| {
            let thread = self.thread_on_screen().then_some(self.conversation_epoch);
            (thread, repository_id)
        });
        let came = now != self.actions_read_for;
        self.actions_read_for = now;
        let mut effects = match now {
            Some((_, repository_id)) if came => self.actions.refresh(repository_id),
            _ => Vec::new(),
        };
        let online = self.online();
        match (page, self.project_config.as_mut()) {
            (Some(id), Some(block)) if block.repository_id() == id => {
                effects.extend(if came {
                    block.refresh(online)
                } else {
                    block.want(online)
                });
            }
            (Some(id), _) => effects.extend(
                self.project_config
                    .insert(ProjectConfigBlock::new(id))
                    .want(online),
            ),
            (None, Some(block)) => block.left(),
            (None, None) => {}
        }
        effects
    }

    /// Read the file again for what is on screen: the window came to the front, or the palette
    /// opened.
    pub(super) fn shared_actions_reread(&mut self) -> Vec<Effect> {
        let mut effects = self
            .actions_repository()
            .map_or_else(Vec::new, |id| self.actions.refresh(id));
        if matches!(self.tab.stack.last(), Some(Route::Repository(_))) {
            effects.extend(self.project_config_refresh());
        }
        effects
    }

    /// Read the block's file again.
    pub(super) fn project_config_refresh(&mut self) -> Vec<Effect> {
        let online = self.online();
        self.project_config
            .as_mut()
            .map_or_else(Vec::new, |block| block.refresh(online))
    }

    fn project_config_input(
        &mut self,
        repository_id: RepositoryId,
        input: ProjectConfigInput,
    ) -> Vec<Effect> {
        let refusal = self.shared_refusal();
        let actions = self.actions.list(repository_id);
        self.project_config
            .as_mut()
            .filter(|block| block.repository_id() == repository_id)
            .map_or_else(Vec::new, |block| block.input(input, actions, refusal))
    }

    /// What an event means for the dialog and the block, after the list took it in. `None` for one
    /// that concerns neither alone.
    fn shared_actions_event(&mut self, event: &actions::Event) -> Option<Vec<Effect>> {
        match event {
            actions::Event::Loaded { repository_id, .. }
            | actions::Event::Written {
                repository_id,
                outcome: Ok(_),
                ..
            } => {
                let mut effects = self.ask_about_refused(*repository_id);
                let actions = self.actions.list(*repository_id);
                let step = self
                    .shared_action
                    .as_mut()
                    .filter(|dialog| dialog.repository_id() == *repository_id)
                    .map_or(DialogStep::Stay, |dialog| dialog.listed(actions));
                effects.extend(self.shared_dialog_step(step));
                (!effects.is_empty()).then_some(effects)
            }
            actions::Event::LoadFailed {
                repository_id,
                failure,
            } => {
                self.refused_run
                    .take_if(|run| run.repository_id == *repository_id)?;
                Some(self.terminals.refuse(failure.message.clone()))
            }
            actions::Event::SharedWritten {
                repository_id,
                write,
                outcome,
            } => {
                let failure = outcome.as_ref().err();
                let mut effects = self
                    .project_config
                    .as_mut()
                    .filter(|block| block.repository_id() == *repository_id)
                    .map_or_else(Vec::new, |block| block.written(write, failure));
                let actions = self.actions.list(*repository_id);
                let step = self
                    .shared_action
                    .as_mut()
                    .filter(|dialog| dialog.repository_id() == *repository_id)
                    .map_or(DialogStep::Stay, |dialog| {
                        dialog.written(write, failure, actions)
                    });
                effects.extend(self.shared_dialog_step(step));
                if failure.is_some() {
                    // Most likely the file changed since it was read: show what it says now.
                    effects.extend(self.actions.refresh(*repository_id));
                    effects.extend(self.project_config_refresh());
                }
                Some(effects)
            }
            actions::Event::ConfigLoaded {
                repository_id,
                outcome,
                sources,
            } => {
                if let Some(block) = self
                    .project_config
                    .as_mut()
                    .filter(|block| block.repository_id() == *repository_id)
                {
                    block.loaded(outcome, *sources);
                }
                Some(Vec::new())
            }
            actions::Event::RunRefused {
                action_id,
                checkout_id,
                chat_id,
            } => {
                let repository_id = self.actions.action(*action_id)?.repository_id;
                self.refused_run = Some(PendingRun {
                    repository_id,
                    action_id: *action_id,
                    checkout_id: *checkout_id,
                    chat_id: *chat_id,
                    noted: false,
                });
                Some(self.actions.refresh(repository_id))
            }
            _ => None,
        }
    }

    /// The daemon refused a run the list here called approved, and the list has been read again:
    /// ask about what the file says now.
    fn ask_about_refused(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        let Some(run) = self
            .refused_run
            .take_if(|run| run.repository_id == repository_id)
        else {
            return Vec::new();
        };
        match self.actions.action(run.action_id).cloned() {
            Some(action) => {
                self.shared_action = Some(SharedActionDialog::new(run, action));
                Vec::new()
            }
            None => self.shared_dialog_step(DialogStep::Gone),
        }
    }

    fn shared_dialog_step(&mut self, step: DialogStep) -> Vec<Effect> {
        match step {
            DialogStep::Stay => Vec::new(),
            DialogStep::Gone => {
                self.shared_action = None;
                self.terminals
                    .refuse(format!("The action is no longer in {FILE}"))
            }
            DialogStep::Run(run) => {
                self.shared_action = None;
                if run.noted
                    && let Some(action) = self.actions.action(run.action_id)
                    && let Some(conversation) = self
                        .conversation
                        .as_mut()
                        .filter(|conversation| conversation.chat_id() == run.chat_id)
                {
                    conversation
                        .record_action_run(action.name.clone(), first_line(&action.command));
                }
                vec![Effect::RunProjectAction {
                    action_id: run.action_id,
                    checkout_id: run.checkout_id,
                    chat_id: run.chat_id,
                }]
            }
        }
    }

    /// [`AppView::shared_action`].
    pub(super) fn shared_action_view(&self) -> Option<SharedActionDialogView> {
        let dialog = self.shared_action.as_ref()?;
        let repository = self.catalog.repository(dialog.repository_id());
        Some(dialog.view(repository.map(|r| r.name.as_str()), self.shared_refusal()))
    }

    /// The Shared actions block of a repository's page.
    pub(super) fn project_config_view(&self, repository_id: RepositoryId) -> ProjectConfigView {
        let fresh;
        let block = match self
            .project_config
            .as_ref()
            .filter(|block| block.repository_id() == repository_id)
        {
            Some(block) => block,
            None => {
                fresh = ProjectConfigBlock::new(repository_id);
                &fresh
            }
        };
        block.view(
            self.actions.list(repository_id),
            self.actions.is_loaded(repository_id),
            self.shared_refusal(),
        )
    }

    // ----- views -----

    /// [`AppView::action_chords`]: the shortcuts of the actions [`Self::run_shortcut`] looks in.
    pub(super) fn action_chords(&self) -> Vec<String> {
        self.actions_repository()
            .map_or_else(Vec::new, |repository_id| {
                self.actions
                    .offered(repository_id)
                    .filter_map(|a| a.shortcut.as_ref().map(ToString::to_string))
                    .collect()
            })
    }

    /// The palette's Actions group.
    pub(super) fn action_commands(&self) -> Vec<ActionCommand> {
        let Some(repository_id) = self.actions_repository() else {
            return Vec::new();
        };
        rows::commands(
            self.actions.offered(repository_id),
            self.repository_checkout(repository_id),
            self.terminals.unavailable(),
        )
    }

    /// The session drawer's Actions section: the thread's repository's actions, as they stand in
    /// the thread's checkout. None without a thread repository or without actions.
    pub(super) fn drawer_actions(&self) -> Option<Vec<ActionRunRowView>> {
        let repository_id = self.thread_repository()?;
        let terminals: Vec<&TerminalSummary> = self.terminals.summaries().collect();
        let rows = rows::run_rows(
            self.actions.offered(repository_id),
            self.repository_checkout(repository_id),
            &terminals,
            self.terminals.unavailable(),
        );
        (!rows.is_empty()).then_some(rows)
    }

    /// A terminal's name: its action's as it is now (renamed or not), else its title, else its
    /// command's first line.
    pub(super) fn terminal_title(&self, t: &TerminalSummary) -> String {
        match t.action_id.and_then(|id| self.actions.action(id)) {
            Some(action) => action.name.clone(),
            None if !t.title.is_empty() => t.title.clone(),
            None => first_line(&t.command),
        }
    }

    /// The properties column's Running dev servers (plan 01a27bad): the local URLs printed by the
    /// running terminals in the checkouts of the thread on screen, its actions' and its shells'.
    pub(super) fn thread_dev_servers(&self) -> Vec<DevServerRowView> {
        let targets = self.thread_targets();
        if targets.is_empty() {
            return Vec::new();
        }
        let chat_id = self
            .conversation
            .as_ref()
            .and_then(|conversation| conversation.chat())
            .map(|chat| chat.id.to_string());
        let remote = self.settings.is_remote();
        let mut rows = crate::dev_servers::rows(
            self.terminals
                .summaries()
                .filter(|t| t.checkout_id.is_some_and(|id| targets.contains(&id)))
                .map(|t| {
                    let stop_off = self
                        .terminals
                        .model(&t.id)
                        .and_then(TerminalViewModel::stop_disabled_reason);
                    (t, self.terminal_title(t), stop_off)
                }),
        );
        if remote {
            crate::dev_servers::add_forwards(
                &mut rows,
                chat_id.as_deref(),
                self.settings.port_forwards(),
            );
        }
        rows
    }

    /// The bottom panel, its tabs named after the actions and checkouts.
    pub(super) fn terminal_panel_view(&self) -> TerminalPanelView {
        let title = |t: &TerminalSummary| self.terminal_title(t);
        let subtitle = |t: &TerminalSummary| {
            t.checkout_id
                .and_then(|id| self.actions.checkout(id))
                .map(|c| c.display_name.clone())
        };
        let mut view = self.terminals.view(&Labels {
            title: &title,
            subtitle: &subtitle,
        });
        view.can_add_to_chat = self.can_add_to_chat();
        view
    }

    /// A repository's actions editor as drawn on its screen.
    pub(super) fn actions_settings_view(&self, repository_id: RepositoryId) -> ActionsSettingsView {
        let mut view = actions::settings::view(
            self.actions_settings
                .as_ref()
                .filter(|s| s.repository_id() == repository_id),
            repository_id,
            self.actions.list(repository_id),
            self.actions.suggestions(repository_id),
            self.actions.is_loaded(repository_id),
            self.online(),
        );
        if self.terminals.is_refused() {
            view.refuse_changes(crate::terminal::NO_ACCESS_REASON);
        }
        view
    }
}
