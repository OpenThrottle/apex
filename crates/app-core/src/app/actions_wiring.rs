//! The app's wiring of project actions and their terminals (plan 69db36ec): which repository
//! "current" means, where an action runs, what each intent reaches, and the views built from the
//! action and terminal models. The models are [`crate::actions`] and [`crate::terminal`].

use ot_client::TerminalSummary;
use ot_client::domain::{ActionShortcut, CheckoutId, ProjectActionId, RepositoryId};

use super::{App, Intent, Route};
use crate::actions::rows::{self, ActionCommand, NO_CHECKOUT_REASON, first_line};
use crate::actions::{
    self, ActionRunRowView, ActionsInput, ActionsSettings, ActionsSettingsView, resolve_checkout,
};
use crate::chat_prefs::WidthClass;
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
                self.terminals.open_shell_typing(checkout_id, command)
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
                .list(id)
                .iter()
                .map(|a| SlashEntry::action(a.id, &a.name, &first_line(&a.command)))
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
        if ran && let Some(conversation) = self.conversation.as_mut() {
            conversation.record_action_run(name, command);
        }
        effects.extend(self.composer.take_slash_word());
        effects
    }

    /// Run an action in its repository's checkout, or say why it cannot.
    fn run_action(&mut self, action_id: ProjectActionId) -> Vec<Effect> {
        let Some(repository_id) = self.actions.action(action_id).map(|a| a.repository_id) else {
            return Vec::new();
        };
        if let Some(reason) = self.terminals.unavailable() {
            return self.terminals.refuse(reason.to_owned());
        }
        match self.repository_checkout(repository_id) {
            Some(checkout_id) => vec![Effect::RunProjectAction {
                action_id,
                checkout_id,
            }],
            None => self.terminals.refuse(NO_CHECKOUT_REASON.to_owned()),
        }
    }

    /// Open a shell where "current" points (decision 4 of plan 74423800): the thread's worktree,
    /// else the main checkout of the repository on screen, else the home folder.
    fn new_terminal(&mut self) -> Vec<Effect> {
        let checkout_id = self
            .actions_repository()
            .and_then(|repository_id| self.repository_checkout(repository_id));
        self.terminals.open_shell(checkout_id)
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
            .list(repository_id)
            .iter()
            .find(|a| a.shortcut.as_ref() == Some(&chord))
            .map(|a| a.id);
        found.map_or_else(Vec::new, |id| self.run_action(id))
    }

    // ----- views -----

    /// [`AppView::action_chords`]: the shortcuts of the actions [`Self::run_shortcut`] looks in.
    pub(super) fn action_chords(&self) -> Vec<String> {
        self.actions_repository()
            .map_or_else(Vec::new, |repository_id| {
                self.actions
                    .list(repository_id)
                    .iter()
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
            self.actions.list(repository_id),
            self.repository_checkout(repository_id),
            self.terminals.unavailable(),
        )
    }

    /// The session drawer's Actions section: the thread's repository's actions, as they stand in
    /// the thread's checkout. None without a thread repository or without actions.
    pub(super) fn drawer_actions(&self) -> Option<Vec<ActionRunRowView>> {
        let repository_id = self.thread_repository()?;
        let actions = self.actions.list(repository_id);
        if actions.is_empty() {
            return None;
        }
        let terminals: Vec<&TerminalSummary> = self.terminals.summaries().collect();
        Some(rows::run_rows(
            actions,
            self.repository_checkout(repository_id),
            &terminals,
            self.terminals.unavailable(),
        ))
    }

    /// A terminal's name: its action's as it is now (renamed or not), else its title, else its
    /// command's first line.
    fn terminal_title(&self, t: &TerminalSummary) -> String {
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
