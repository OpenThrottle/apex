//! The app's wiring of automation runs (plan 9be2c046): which screen an intent reaches, what a
//! finished write does to the list, the detail and the navigation stack, and the chat list's
//! "Automation" marker. The screens themselves are [`crate::automations`],
//! [`crate::automation_detail`] and [`crate::automation_editor`].

use ot_client::domain::{ApprovalState, AutomationId, AutomationRunId, ChatId, PlanId, ProjectId};
use ot_client::{AutomationListItem, RunSubjectName};

use super::{App, Intent, Route};
use crate::automation_detail::{
    self, AutomationDetailScreen, AutomationDetailView, CommandRunInput, CommandRunScreen,
    CommandRunUpdate, CommandRunWrite, RunContext,
};
use crate::automation_editor::{self, AutomationEditorScreen};
use crate::automation_item_picker::{AutomationItemInput, ItemPicker};
use crate::automation_runs::{
    self, AutomationRunsAboutView, AutomationRunsFilter, AutomationRunsInput, AutomationRunsReader,
    AutomationRunsScreen, AutomationRunsSubject, AutomationRunsView,
};
use crate::automations::{self, AutomationWritten, AutomationsInput, AutomationsView};
use crate::chat_list::{ChatListView, ChatRowView, RowDetails};
use crate::client::ClientFailure;
use crate::effect::Effect;

impl App {
    /// The automations list as drawn, with repository and agent names.
    pub(super) fn automations_view(&self) -> AutomationsView {
        let mut view = self.automations.view(&automations::ListContext {
            catalog: &self.catalog,
            setup: self.automation_setup.as_ref(),
            wake: self.settings.wake(),
        });
        view.item_picker = self
            .item_picker
            .as_ref()
            .map(|picker| picker.view(self.online()));
        view
    }

    /// The chat sidebar with each automation chat's automation named, when the automations list has
    /// loaded (a chat an automation made carries an "Automation" marker either way), and each plan
    /// chat's plan titled, when the app knows the plan.
    pub(super) fn chat_list_view(&self) -> ChatListView {
        let mut view = self.chat_list.view(self.selected_chat());
        for section in &mut view.sections {
            section.badge = section
                .project_id
                .as_deref()
                .and_then(|id| id.parse::<ProjectId>().ok())
                .and_then(|id| self.catalog.project(id))
                .map(|summary| crate::badge::badge_of(&summary.project));
        }
        for row in view.sections.iter_mut().flat_map(|s| s.rows.iter_mut()) {
            row.automation_name = row
                .automation_id
                .as_deref()
                .and_then(|id| id.parse::<AutomationId>().ok())
                .and_then(|id| self.automations.name_of(id))
                .map(str::to_owned);
            row.plan_title = row
                .plan_id
                .as_deref()
                .and_then(|id| id.parse::<PlanId>().ok())
                .and_then(|id| self.known_plan_title(id));
        }
        view.row_details = self.composer.row_details().options();
        view.row_details_active = self.composer.row_details() != RowDetails::default();
        for section in &mut view.sections {
            self.apply_row_details(&mut section.rows);
        }
        view
    }

    /// Show on `rows` what this device's Row details choice asks for.
    pub(super) fn apply_row_details(&self, rows: &mut [ChatRowView]) {
        let details = self.composer.row_details();
        for row in rows {
            crate::chat_list::apply_details(row, &details, self.composer.capabilities());
        }
    }

    /// An automation's detail as drawn: the open screen's, or an empty one while it loads.
    pub(super) fn automation_detail_view(&self, id: AutomationId) -> AutomationDetailView {
        let cx = automation_detail::Context {
            catalog: &self.catalog,
            setup: self.automation_setup.as_ref(),
            clock: &self.config.clock,
            thread: &|chat| self.thread_title(chat),
        };
        let mut view = match self.automation.as_ref().filter(|s| s.automation_id() == id) {
            Some(screen) => screen.view(&cx),
            None => AutomationDetailScreen::new(id, None).view(&cx),
        };
        view.inspector_open = self.composer.inspector_open(self.inspector_width());
        view.item_picker = self
            .item_picker
            .as_ref()
            .filter(|picker| picker.automation_id() == id)
            .map(|picker| picker.view(self.online()));
        view
    }

    fn thread_title(&self, id: ChatId) -> Option<String> {
        self.chat_list.chat(id).map(|item| item.chat.title.clone())
    }

    /// The Runs view as drawn for `filter`.
    pub(super) fn automation_runs_view(&self, filter: &AutomationRunsFilter) -> AutomationRunsView {
        let now = self.config.clock.now_ms();
        let name = |id| self.automations.name_of(id).map(str::to_owned);
        let thread = |id| self.thread_title(id);
        match self
            .automation_runs
            .as_ref()
            .filter(|runs| runs.filter() == filter)
        {
            Some(runs) => runs.view(now, &name, &thread),
            None => {
                AutomationRunsScreen::new(filter.clone(), self.online()).view(now, &name, &thread)
            }
        }
    }

    /// The runs about an issue or a pull request, for its page; `filter` is what All runs opens.
    pub(super) fn runs_about_view(
        &self,
        subject: &RunSubjectName,
        filter: AutomationRunsSubject,
    ) -> Option<AutomationRunsAboutView> {
        self.runs_about
            .view(subject, filter, self.config.clock.now_ms(), &|id| {
                self.automations.name_of(id).map(str::to_owned)
            })
    }

    /// The Runs view on top was opened, or shown again.
    pub(super) fn enter_automation_runs(&mut self, filter: AutomationRunsFilter) -> Vec<Effect> {
        // The list names each run's automation.
        let mut effects = self.automations.follow();
        effects.extend(self.chat_list.follow());
        if self
            .automation_runs
            .as_ref()
            .is_none_or(|runs| *runs.filter() != filter)
        {
            self.automation_runs = Some(AutomationRunsScreen::new(filter, self.online()));
        }
        if let Some(runs) = self.automation_runs.as_mut() {
            effects.extend(runs.refresh());
        }
        effects
    }

    /// Read the lists of runs on show again: a run changed, or the daemon is back.
    pub(super) fn refresh_run_lists(&mut self) -> Vec<Effect> {
        let on_stack = |pred: fn(&Route) -> bool| self.tab.stack.iter().any(pred);
        let listed = on_stack(|route| matches!(route, Route::AutomationRuns(_)));
        let about =
            on_stack(|route| matches!(route, Route::Issue { .. } | Route::PullRequest { .. }));
        let mut effects = Vec::new();
        if listed && let Some(runs) = self.automation_runs.as_mut() {
            effects.extend(runs.refresh());
        }
        if about {
            effects.extend(self.runs_about.refresh());
        }
        effects
    }

    pub(super) fn automation_runs_event(&mut self, event: automation_runs::Event) -> Vec<Effect> {
        match &event {
            automation_runs::Event::Loaded {
                reader: AutomationRunsReader::About,
                ..
            } => self.runs_about.update(event),
            _ => self
                .automation_runs
                .as_mut()
                .map_or_else(Vec::new, |runs| runs.update(event)),
        }
    }

    /// A filter or Load more of the Runs view. The filter is the route's, so Back and a restart keep
    /// it.
    fn automation_runs_input(&mut self, input: AutomationRunsInput) -> Vec<Effect> {
        let (Some(Route::AutomationRuns(on_show)), Some(runs)) =
            (self.tab.stack.last_mut(), self.automation_runs.as_mut())
        else {
            return Vec::new();
        };
        let effects = runs.input(input);
        on_show.clone_from(runs.filter());
        effects
    }

    /// An open automation waited a minute for its next check.
    pub(super) fn automation_ticked(&mut self, id: AutomationId, token: u64) -> Vec<Effect> {
        let on_top = self.tab.stack.last() == Some(&Route::Automation(id));
        self.automation
            .as_mut()
            .filter(|screen| screen.automation_id() == id)
            .map_or_else(Vec::new, |screen| screen.ticked(token, on_top))
    }

    /// Ask which issue or pull request to run `id` on. `None` when it runs for nothing in
    /// particular.
    fn ask_for_item(&mut self, id: AutomationId) -> Option<Vec<Effect>> {
        let item = self
            .automation
            .as_ref()
            .filter(|screen| screen.automation_id() == id)
            .and_then(AutomationDetailScreen::item)
            .or_else(|| self.automations.item(id))?;
        if !item.automation.draft.spec.watches_items() {
            return None;
        }
        if !self.online() || item.automation.approval_state == ApprovalState::Pending {
            return Some(Vec::new());
        }
        let repository = item.automation.draft.workspace.repository_id();
        let name = self
            .catalog
            .repository(repository)
            .map_or_else(|| "the repository".to_owned(), |r| r.name.clone());
        let (picker, effects) = ItemPicker::open(item, name)?;
        self.item_picker = Some(picker);
        Some(effects)
    }

    fn item_input(&mut self, input: AutomationItemInput) -> Vec<Effect> {
        match input {
            AutomationItemInput::SetQuery { text } => self
                .item_picker
                .as_mut()
                .map_or_else(Vec::new, |picker| picker.set_query(&text)),
            AutomationItemInput::Cancel => {
                self.item_picker = None;
                Vec::new()
            }
            AutomationItemInput::Pick { key } => {
                if !self.online() {
                    return Vec::new();
                }
                let Some(picker) = self.item_picker.take() else {
                    return Vec::new();
                };
                let id = picker.automation_id();
                match (self.tab.stack.last(), self.automation.as_mut()) {
                    (Some(Route::Automation(on)), Some(screen))
                        if *on == id && screen.automation_id() == id =>
                    {
                        screen.run_on(key)
                    }
                    _ => self.automations.run_on(id, key),
                }
            }
        }
    }

    /// A command run as drawn: over its automation's detail, whose list stays beside it.
    pub(super) fn automation_run_view(
        &self,
        id: AutomationId,
        run_id: AutomationRunId,
    ) -> AutomationDetailView {
        let cx = self.run_context(id);
        let run = match self
            .automation_run
            .as_ref()
            .filter(|r| r.run_id() == run_id)
        {
            Some(screen) => screen.view(&cx),
            None => CommandRunScreen::new(id, run_id, self.online()).view(&cx),
        };
        let mut view = self.automation_detail_view(id);
        view.name.clone_from(&run.automation_name);
        view.toolbar = run.toolbar.clone();
        view.run = Some(run);
        view
    }

    fn run_context(&self, id: AutomationId) -> RunContext<'_> {
        RunContext {
            automation: self.automations.item(id),
            automations_loaded: self.automations.is_loaded(),
            sending: self.automations.answering(),
            now: self.config.clock.now_ms(),
        }
    }

    /// The run on top was opened, or shown again.
    pub(super) fn enter_automation_run(
        &mut self,
        automation_id: AutomationId,
        run_id: AutomationRunId,
    ) -> Vec<Effect> {
        // The list is drawn beside the run on a wide layout.
        let mut effects = self.automations.update(automations::Event::Opened);
        effects.extend(self.load_catalog());
        if self.automation_run.as_ref().map(CommandRunScreen::run_id) != Some(run_id) {
            self.automation_run = Some(CommandRunScreen::new(automation_id, run_id, self.online()));
        }
        effects.extend(self.refresh_automation_run());
        effects
    }

    pub(super) fn refresh_automation_run(&mut self) -> Vec<Effect> {
        self.automation_run
            .as_mut()
            .map_or_else(Vec::new, CommandRunScreen::refresh)
    }

    /// Whether the open run's page is anywhere in the tab on show.
    pub(super) fn automation_run_in_stack(&self) -> bool {
        self.automation_run.as_ref().is_some_and(|screen| {
            self.tab.stack.iter().any(|route| {
                matches!(route, Route::AutomationRun { run_id, .. } if *run_id == screen.run_id())
            })
        })
    }

    /// Nothing shows the open run any more: forget it and stop following its log.
    pub(super) fn drop_closed_run(&mut self) -> Option<Effect> {
        if self.automation_run.is_none() || self.automation_run_in_stack() {
            return None;
        }
        self.automation_run = None;
        Some(Effect::UnfollowRunLog)
    }

    fn command_run_input(&mut self, input: CommandRunInput) -> Vec<Effect> {
        let Some(mut screen) = self.automation_run.take() else {
            return Vec::new();
        };
        let on_top = matches!(
            self.tab.stack.last(),
            Some(Route::AutomationRun { run_id, .. }) if *run_id == screen.run_id()
        );
        let effects = if on_top {
            screen.input(input, &self.run_context(screen.automation_id()))
        } else {
            Vec::new()
        };
        self.automation_run = Some(screen);
        effects
    }

    /// Something arrived for the run `run_id`. Starting it over opens the new run in its place.
    pub(super) fn command_run_updated(
        &mut self,
        run_id: AutomationRunId,
        update: CommandRunUpdate,
    ) -> Vec<Effect> {
        let started = match &update {
            CommandRunUpdate::Wrote {
                write: CommandRunWrite::StartOver,
                outcome: Ok(run),
            } => Some((run.automation_id, run.id)),
            _ => None,
        };
        let Some(screen) = self
            .automation_run
            .as_mut()
            .filter(|r| r.run_id() == run_id)
        else {
            return Vec::new();
        };
        let effects = screen.update(update);
        if let Some((automation_id, new_id)) = started
            && let Some(top) = self.tab.stack.last_mut()
            && matches!(top, Route::AutomationRun { run_id: on, .. } if *on == run_id)
        {
            *top = Route::AutomationRun {
                automation_id,
                run_id: new_id,
            };
            return self.enter();
        }
        effects
    }

    /// The daemon answered an answer: the question leaves, and an open run shows how it ended.
    pub(super) fn run_question_answered(
        &mut self,
        run_id: AutomationRunId,
        name: String,
        outcome: Result<(), ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = self.automations.answer_landed(run_id, name, outcome);
        if self.automation_run.as_ref().map(CommandRunScreen::run_id) == Some(run_id) {
            effects.extend(self.refresh_automation_run());
        }
        effects
    }

    /// The editor's events; a clean save leaves it: a new automation opens on its own detail (with
    /// Back to the list), an edit goes back to where it came from.
    pub(super) fn automation_editor_event(
        &mut self,
        event: automation_editor::Event,
    ) -> Vec<Effect> {
        // A new webhook automation stays in the editor, which shows its URL and secret once; the
        // list still learns of it.
        if let automation_editor::Event::WebhookCreated { item, .. } = &event {
            self.automations.upsert((**item).clone());
        }
        let saved = match &event {
            automation_editor::Event::Saved { item } => Some((**item).clone()),
            _ => None,
        };
        let created = self
            .automation_editor
            .as_ref()
            .is_some_and(|e| e.automation_id().is_none());
        let mut effects = self
            .automation_editor
            .as_mut()
            .map_or_else(Vec::new, |e| e.update(event));
        if let Some(item) = saved {
            let id = item.automation.id;
            self.automations.upsert(item.clone());
            if let Some(detail) = self.automation.as_mut().filter(|d| d.automation_id() == id) {
                effects
                    .extend(detail.update(automation_detail::Event::Written { item: Some(item) }));
                effects.extend(detail.update(automation_detail::Event::Refresh));
            }
            if self.tab.stack.last() == Some(&Route::AutomationEditor) {
                if created {
                    if let Some(top) = self.tab.stack.last_mut() {
                        *top = Route::Automation(id);
                    }
                } else {
                    self.tab.stack.pop();
                }
                effects.extend(self.enter());
            }
        }
        effects
    }

    /// The reveal's Done: an automation just made opens its detail, as a clean save does.
    fn finish_webhook_reveal(&mut self) -> Vec<Effect> {
        let Some(editor) = self.automation_editor.as_mut() else {
            return Vec::new();
        };
        let id = editor.automation_id();
        if !editor.webhook_reveal_done() {
            return Vec::new();
        }
        if let (Some(id), Some(top)) = (id, self.tab.stack.last_mut())
            && *top == Route::AutomationEditor
        {
            *top = Route::Automation(id);
            return self.enter();
        }
        Vec::new()
    }

    /// `automation.get` answered: for the detail, the editor still waiting for its automation, and
    /// the list when it is open.
    pub(super) fn automation_loaded(
        &mut self,
        id: AutomationId,
        outcome: Result<Option<AutomationListItem>, ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Ok(Some(item)) = &outcome
            && self.automations.is_open()
        {
            self.automations.upsert(item.clone());
        }
        if let Some(detail) = self.automation.as_mut().filter(|d| d.automation_id() == id) {
            effects.extend(detail.update(match &outcome {
                Ok(item) => automation_detail::Event::Loaded { item: item.clone() },
                Err(failure) => automation_detail::Event::LoadFailed {
                    failure: failure.clone(),
                },
            }));
        }
        if let Some(editor) = self
            .automation_editor
            .as_mut()
            .filter(|e| e.automation_id() == Some(id))
        {
            match outcome {
                Ok(Some(item)) => effects.extend(editor.automation_loaded(&item)),
                Ok(None) => editor.set_error("That automation no longer exists".to_owned()),
                Err(failure) => {
                    if let Some(message) = failure.display() {
                        editor.set_error(message);
                    }
                }
            }
        }
        effects
    }

    /// A write from the list's toggle or the detail's buttons answered.
    pub(super) fn automation_written(
        &mut self,
        id: AutomationId,
        outcome: Result<AutomationWritten, ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        match outcome {
            Ok(AutomationWritten::Item(item)) => {
                effects.extend(
                    self.automations
                        .update(automations::Event::Written { item: item.clone() }),
                );
                if let Some(detail) = self.automation.as_mut().filter(|d| d.automation_id() == id) {
                    effects.extend(
                        detail.update(automation_detail::Event::Written { item: Some(item) }),
                    );
                }
            }
            Ok(AutomationWritten::RunStarted) => {
                effects.extend(
                    self.automations
                        .update(automations::Event::Settled { automation_id: id }),
                );
                if let Some(detail) = self.automation.as_mut().filter(|d| d.automation_id() == id) {
                    effects.extend(detail.update(automation_detail::Event::Written { item: None }));
                }
            }
            Ok(AutomationWritten::Duplicated(copy)) => {
                let copy_id = copy.automation.id;
                self.automations.upsert(copy);
                effects.extend(
                    self.automations
                        .update(automations::Event::Settled { automation_id: id }),
                );
                if let Some(detail) = self.automation.as_mut().filter(|d| d.automation_id() == id) {
                    effects.extend(detail.update(automation_detail::Event::Written { item: None }));
                }
                // The copy opens, with Back to the automation it was made from.
                if self.tab.stack.last() == Some(&Route::Automation(id)) {
                    self.tab.stack.push(Route::Automation(copy_id));
                    effects.extend(self.enter());
                }
            }
            Ok(AutomationWritten::Deleted) => {
                self.automations.remove(id);
                if self.tab.stack.last() == Some(&Route::Automation(id)) {
                    self.tab.stack.pop();
                    effects.extend(self.enter());
                }
                if self
                    .automation
                    .as_ref()
                    .is_some_and(|d| d.automation_id() == id)
                {
                    self.automation = None;
                }
            }
            Err(failure) => {
                effects.extend(self.automations.update(automations::Event::WriteFailed {
                    automation_id: id,
                    failure: failure.clone(),
                }));
                if let Some(detail) = self.automation.as_mut().filter(|d| d.automation_id() == id) {
                    effects
                        .extend(detail.update(automation_detail::Event::WriteFailed { failure }));
                }
            }
        }
        effects
    }

    fn open_automation_editor(&mut self, automation_id: Option<String>) -> Vec<Effect> {
        let id = match automation_id.map(|text| text.parse::<AutomationId>()) {
            Some(Ok(id)) => Some(id),
            Some(Err(_)) => return Vec::new(),
            None => None,
        };
        let clock = self.config.clock.clone();
        let editor = match id {
            Some(id) => {
                let known = self
                    .automation
                    .as_ref()
                    .filter(|d| d.automation_id() == id)
                    .and_then(AutomationDetailScreen::item)
                    .or_else(|| self.automations.item(id));
                AutomationEditorScreen::edit(id, known, clock, self.timezone.clone())
            }
            None => AutomationEditorScreen::create(clock, self.timezone.clone()),
        };
        self.push_automation_editor(editor)
    }

    /// Push `editor` over the current route, told the connection, catalog and agent setup.
    fn push_automation_editor(&mut self, mut editor: AutomationEditorScreen) -> Vec<Effect> {
        editor.set_online(self.online());
        editor.set_remote(self.settings.is_remote());
        editor.set_catalog(&self.catalog);
        // Entering refreshes the editor, which asks what its allowed commands grant.
        if let Some(setup) = &self.automation_setup {
            editor.set_setup(setup);
        }
        editor.set_agents_off(&self.agents_off);
        self.automation_editor = Some(editor);
        self.tab.stack.push(Route::AutomationEditor);
        self.enter()
    }

    /// An event for the editor, when it is on top.
    fn automation_editor_intent(&mut self, event: automation_editor::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.automation_editor.as_mut()) {
            (Some(Route::AutomationEditor), Some(editor)) => editor.user_update(event),
            _ => Vec::new(),
        }
    }

    /// An event for an automation's detail, when it is on top.
    fn automation_detail_intent(&mut self, event: automation_detail::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.automation.as_mut()) {
            (Some(Route::Automation(id)), Some(screen)) if screen.automation_id() == *id => {
                screen.update(event)
            }
            _ => Vec::new(),
        }
    }

    /// The intents of the automation screens; every other intent is not one of them.
    pub(super) fn automation_intent(&mut self, intent: Intent) -> Vec<Effect> {
        use automation_editor::Event as E;
        match intent {
            Intent::OpenAutomation { automation_id } => match automation_id.parse() {
                Ok(id) => {
                    // From one of its runs, back to the automation it was opened from.
                    if let [.., Route::Automation(below), Route::AutomationRun { .. }] =
                        self.tab.stack.as_slice()
                        && *below == id
                    {
                        self.tab.stack.pop();
                        return self.enter();
                    }
                    self.tab.stack.push(Route::Automation(id));
                    self.enter()
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenAutomationEditor { automation_id } => {
                self.open_automation_editor(automation_id)
            }
            Intent::OpenAutomationExample { example } => {
                let editor = AutomationEditorScreen::from_example(
                    self.config.clock.clone(),
                    self.timezone.clone(),
                    example,
                );
                self.push_automation_editor(editor)
            }
            Intent::OpenAutomationRun {
                automation_id,
                run_id,
            } => match (automation_id.parse(), run_id.parse()) {
                (Ok(automation_id), Ok(run_id)) => {
                    self.tab.stack.push(Route::AutomationRun {
                        automation_id,
                        run_id,
                    });
                    self.enter()
                }
                _ => Vec::new(),
            },
            Intent::CommandRun { input } => self.command_run_input(input),
            Intent::AnswerRunQuestion {
                run_id,
                name,
                choice,
                note,
            } => match run_id.parse() {
                Ok(run_id) => self.automations.answer(run_id, name, choice, note),
                Err(_) => Vec::new(),
            },
            // The list is on top, or beside an open detail.
            Intent::Automations { input } => match self.tab.stack.last() {
                Some(Route::Automations | Route::Automation(_) | Route::AutomationRun { .. }) => {
                    if let AutomationsInput::RunNow { automation_id } = &input
                        && let Ok(id) = automation_id.parse()
                        && let Some(effects) = self.ask_for_item(id)
                    {
                        return effects;
                    }
                    self.automations.update(automations::Event::Input(input))
                }
                _ => Vec::new(),
            },
            Intent::SetAutomationEnabled {
                automation_id,
                enabled,
            } => {
                let Ok(id) = automation_id.parse::<AutomationId>() else {
                    return Vec::new();
                };
                match self.tab.stack.last() {
                    Some(Route::Automation(on)) if *on == id => {
                        self.automation_detail_intent(automation_detail::Event::EnabledTapped {
                            enabled,
                        })
                    }
                    // The list beside an open detail toggles the other rows.
                    Some(
                        Route::Automations | Route::Automation(_) | Route::AutomationRun { .. },
                    ) => self.automations.update(automations::Event::ToggleTapped {
                        automation_id: id,
                        enabled,
                    }),
                    _ => Vec::new(),
                }
            }
            Intent::ApproveAutomation => {
                self.automation_detail_intent(automation_detail::Event::ApproveTapped)
            }
            Intent::AutomationItem { input } => self.item_input(input),
            Intent::OpenAutomationRuns { filter } => {
                let route = Route::AutomationRuns(filter);
                if self.tab.stack.last() != Some(&route) {
                    self.tab.stack.push(route);
                }
                self.enter()
            }
            Intent::AutomationRuns { input } => self.automation_runs_input(input),
            Intent::RunAutomationNow => {
                if let Some(Route::Automation(id)) = self.tab.stack.last()
                    && let Some(effects) = self.ask_for_item(*id)
                {
                    return effects;
                }
                self.automation_detail_intent(automation_detail::Event::RunNowTapped)
            }
            Intent::DuplicateAutomation => {
                self.automation_detail_intent(automation_detail::Event::DuplicateTapped)
            }
            Intent::DeleteAutomation => {
                self.automation_detail_intent(automation_detail::Event::DeleteTapped)
            }
            Intent::ConfirmDeleteAutomation => {
                self.automation_detail_intent(automation_detail::Event::DeleteConfirmed)
            }
            Intent::CancelDeleteAutomation => {
                self.automation_detail_intent(automation_detail::Event::DeleteCancelled)
            }
            Intent::LoadMoreAutomationRuns => {
                self.automation_detail_intent(automation_detail::Event::LoadMoreTapped)
            }
            Intent::AutomationDetail {
                input:
                    automation_detail::AutomationDetailInput::OpenWorktreeTerminal { checkout_id },
            } => {
                let checkout = match (self.tab.stack.last(), self.automation.as_ref()) {
                    (Some(Route::Automation(id)), Some(screen))
                        if screen.automation_id() == *id =>
                    {
                        screen.worktree(&checkout_id).map(|(id, _)| id)
                    }
                    _ => None,
                };
                checkout.map_or_else(Vec::new, |id| self.terminals.open_shell(Some(id), None))
            }
            Intent::AutomationDetail { input } => {
                self.automation_detail_intent(automation_detail::Event::Input(input))
            }
            Intent::SetDeviceTimezone { timezone } => {
                let timezone = timezone.trim();
                if !timezone.is_empty() {
                    self.timezone = timezone.to_owned();
                    return self
                        .chat_list
                        .update(crate::chat_list::Event::SetTimezone(timezone.to_owned()));
                }
                Vec::new()
            }
            Intent::SetAutomationName { name } => {
                self.automation_editor_intent(E::NameChanged(name))
            }
            Intent::SetAutomationPrompt { prompt } => {
                self.automation_editor_intent(E::PromptChanged(prompt))
            }
            Intent::AutomationWebhook {
                input: automation_editor::WebhookInput::RevealDismissed,
            } => self.finish_webhook_reveal(),
            Intent::AutomationWebhook { input } => self.automation_editor_intent(E::Webhook(
                Box::new(automation_editor::WebhookEvent::Input(input)),
            )),
            Intent::AutomationCommand { input } => self.automation_editor_intent(E::Command(input)),
            Intent::AutomationItems { input } => self.automation_editor_intent(E::Items(input)),
            Intent::SetAutomationWhenBusy { when_busy } => {
                self.automation_editor_intent(E::WhenBusySelected(when_busy))
            }
            Intent::SetAutomationDestination { destination } => {
                self.automation_editor_intent(E::DestinationSelected(destination))
            }
            Intent::SetAutomationProject { project_id } => {
                match project_id.map(|text| text.parse()) {
                    Some(Ok(id)) => self.automation_editor_intent(E::ProjectSelected(Some(id))),
                    Some(Err(_)) => Vec::new(),
                    None => self.automation_editor_intent(E::ProjectSelected(None)),
                }
            }
            Intent::SetAutomationRepository { repository_id } => match repository_id.parse() {
                Ok(id) => self.automation_editor_intent(E::RepositorySelected(id)),
                Err(_) => Vec::new(),
            },
            Intent::ToggleAutomationAdditionalRepository { repository_id } => {
                match repository_id.parse() {
                    Ok(id) => self.automation_editor_intent(E::AdditionalRepositoryToggled(id)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::SetAutomationWorkspace { checkout_id } => {
                match checkout_id.map(|text| text.parse()) {
                    Some(Ok(id)) => self.automation_editor_intent(E::WorkspaceSelected(Some(id))),
                    Some(Err(_)) => Vec::new(),
                    None => self.automation_editor_intent(E::WorkspaceSelected(None)),
                }
            }
            Intent::SetAutomationBaseBranch { branch } => {
                self.automation_editor_intent(E::BaseBranchChanged(branch))
            }
            Intent::SetAutomationDriver { driver } => {
                self.automation_editor_intent(E::DriverSelected(driver))
            }
            Intent::SetAutomationModel { model } => {
                self.automation_editor_intent(E::ModelSelected(model))
            }
            Intent::SetAutomationEffort { effort } => {
                self.automation_editor_intent(E::EffortSelected(effort))
            }
            Intent::SetAutomationAccess { access } => {
                self.automation_editor_intent(E::AccessSelected(access))
            }
            Intent::SetAutomationTriggerKind { kind } => {
                self.automation_editor_intent(E::KindSelected(kind))
            }
            Intent::SetAutomationTime { time } => {
                self.automation_editor_intent(E::TimeChanged(time))
            }
            Intent::ToggleAutomationWeekday { weekday } => {
                self.automation_editor_intent(E::WeekdayToggled(weekday))
            }
            Intent::SetAutomationOnceDate { date } => {
                self.automation_editor_intent(E::OnceDateChanged(date))
            }
            Intent::SetAutomationOnceTime { time } => {
                self.automation_editor_intent(E::OnceTimeChanged(time))
            }
            Intent::SetAutomationInterval { every } => {
                self.automation_editor_intent(E::EveryChanged(every))
            }
            Intent::SetAutomationIntervalUnit { unit } => {
                self.automation_editor_intent(E::UnitSelected(unit))
            }
            Intent::SetAutomationCron { expression } => {
                self.automation_editor_intent(E::CronChanged(expression))
            }
            Intent::SetAutomationTimezone { timezone } => {
                self.automation_editor_intent(E::TimezoneChanged(timezone))
            }
            Intent::SetAutomationMisfire { policy } => {
                self.automation_editor_intent(E::MisfireSelected(policy))
            }
            Intent::SetAutomationTimeout { minutes } => {
                self.automation_editor_intent(E::TimeoutChanged(minutes))
            }
            Intent::SetAutomationKeepWorktrees { text } => {
                self.automation_editor_intent(E::KeepWorktreesChanged(text))
            }
            Intent::SetAutomationKeepDays { text } => {
                self.automation_editor_intent(E::KeepDaysChanged(text))
            }
            Intent::SetAutomationCompactBetweenRuns { enabled } => {
                self.automation_editor_intent(E::CompactBetweenRunsChanged(enabled))
            }
            Intent::SetAutomationNotifyOnSuccess { enabled } => {
                self.automation_editor_intent(E::NotifyOnSuccessChanged(enabled))
            }
            Intent::SetAutomationAllowedCommands { text } => {
                self.automation_editor_intent(E::AllowedCommandsChanged(text))
            }
            Intent::SetAutomationDraftEnabled { enabled } => {
                self.automation_editor_intent(E::EnabledChanged(enabled))
            }
            Intent::SaveAutomation => self.automation_editor_intent(E::SaveTapped),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod command_run_tests;
