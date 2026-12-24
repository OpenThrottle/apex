//! The app's wiring of scheduled runs (plan 9be2c046): which screen an intent reaches, what a
//! finished write does to the list, the detail and the navigation stack, and the chat list's
//! "Scheduled" marker. The screens themselves are [`crate::scheduled`],
//! [`crate::schedule_detail`] and [`crate::schedule_editor`].

use ot_client::ScheduleListItem;
use ot_client::domain::{PlanId, ProjectId, ScheduleId};

use super::{App, Intent, Route};
use crate::chat_list::{ChatListView, ChatRowView, RowDetails};
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::schedule_detail::{self, ScheduleDetailScreen, ScheduleDetailView};
use crate::schedule_editor::{self, ScheduleEditorScreen};
use crate::scheduled::{self, ScheduleWritten, ScheduledView};

impl App {
    /// The schedules list as drawn, with repository and agent names.
    pub(super) fn scheduled_view(&self) -> ScheduledView {
        self.scheduled.view(&scheduled::ListContext {
            catalog: &self.catalog,
            setup: self.schedule_setup.as_ref(),
            wake: self.settings.wake(),
        })
    }

    /// The chat sidebar with each scheduled chat's schedule named, when the schedules list has
    /// loaded (a chat a schedule made carries a "Scheduled" marker either way), and each plan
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
            row.schedule_name = row
                .schedule_id
                .as_deref()
                .and_then(|id| id.parse::<ScheduleId>().ok())
                .and_then(|id| self.scheduled.name_of(id))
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

    /// A schedule's detail as drawn: the open screen's, or an empty one while it loads.
    pub(super) fn schedule_detail_view(&self, id: ScheduleId) -> ScheduleDetailView {
        let cx = schedule_detail::Context {
            catalog: &self.catalog,
            setup: self.schedule_setup.as_ref(),
            clock: &self.config.clock,
        };
        let mut view = match self.schedule.as_ref().filter(|s| s.schedule_id() == id) {
            Some(screen) => screen.view(&cx),
            None => ScheduleDetailScreen::new(id, None).view(&cx),
        };
        view.inspector_open = self.composer.inspector_open(self.inspector_width());
        view
    }

    /// The editor's events; a clean save leaves it: a new schedule opens on its own detail (with
    /// Back to the list), an edit goes back to where it came from.
    pub(super) fn schedule_editor_event(&mut self, event: schedule_editor::Event) -> Vec<Effect> {
        // A new webhook schedule stays in the editor, which shows its URL and secret once; the
        // list still learns of it.
        if let schedule_editor::Event::WebhookCreated { item, .. } = &event {
            self.scheduled.upsert((**item).clone());
        }
        let saved = match &event {
            schedule_editor::Event::Saved { item } => Some((**item).clone()),
            _ => None,
        };
        let created = self
            .schedule_editor
            .as_ref()
            .is_some_and(|e| e.schedule_id().is_none());
        let mut effects = self
            .schedule_editor
            .as_mut()
            .map_or_else(Vec::new, |e| e.update(event));
        if let Some(item) = saved {
            let id = item.schedule.id;
            self.scheduled.upsert(item.clone());
            if let Some(detail) = self.schedule.as_mut().filter(|d| d.schedule_id() == id) {
                effects.extend(detail.update(schedule_detail::Event::Written { item: Some(item) }));
                effects.extend(detail.update(schedule_detail::Event::Refresh));
            }
            if self.tab.stack.last() == Some(&Route::ScheduleEditor) {
                if created {
                    if let Some(top) = self.tab.stack.last_mut() {
                        *top = Route::Schedule(id);
                    }
                } else {
                    self.tab.stack.pop();
                }
                effects.extend(self.enter());
            }
        }
        effects
    }

    /// The reveal's Done: a schedule just made opens its detail, as a clean save does.
    fn finish_webhook_reveal(&mut self) -> Vec<Effect> {
        let Some(editor) = self.schedule_editor.as_mut() else {
            return Vec::new();
        };
        let id = editor.schedule_id();
        if !editor.webhook_reveal_done() {
            return Vec::new();
        }
        if let (Some(id), Some(top)) = (id, self.tab.stack.last_mut())
            && *top == Route::ScheduleEditor
        {
            *top = Route::Schedule(id);
            return self.enter();
        }
        Vec::new()
    }

    /// `scheduling.get` answered: for the detail, the editor still waiting for its schedule, and
    /// the list when it is open.
    pub(super) fn schedule_loaded(
        &mut self,
        id: ScheduleId,
        outcome: Result<Option<ScheduleListItem>, ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Ok(Some(item)) = &outcome
            && self.scheduled.is_open()
        {
            self.scheduled.upsert(item.clone());
        }
        if let Some(detail) = self.schedule.as_mut().filter(|d| d.schedule_id() == id) {
            effects.extend(detail.update(match &outcome {
                Ok(item) => schedule_detail::Event::Loaded { item: item.clone() },
                Err(failure) => schedule_detail::Event::LoadFailed {
                    failure: failure.clone(),
                },
            }));
        }
        if let Some(editor) = self
            .schedule_editor
            .as_mut()
            .filter(|e| e.schedule_id() == Some(id))
        {
            match outcome {
                Ok(Some(item)) => effects.extend(editor.schedule_loaded(&item)),
                Ok(None) => editor.set_error("That schedule no longer exists".to_owned()),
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
    pub(super) fn schedule_written(
        &mut self,
        id: ScheduleId,
        outcome: Result<ScheduleWritten, ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        match outcome {
            Ok(ScheduleWritten::Item(item)) => {
                effects.extend(
                    self.scheduled
                        .update(scheduled::Event::Written { item: item.clone() }),
                );
                if let Some(detail) = self.schedule.as_mut().filter(|d| d.schedule_id() == id) {
                    effects.extend(
                        detail.update(schedule_detail::Event::Written { item: Some(item) }),
                    );
                }
            }
            Ok(ScheduleWritten::RunStarted) => {
                effects.extend(
                    self.scheduled
                        .update(scheduled::Event::Settled { schedule_id: id }),
                );
                if let Some(detail) = self.schedule.as_mut().filter(|d| d.schedule_id() == id) {
                    effects.extend(detail.update(schedule_detail::Event::Written { item: None }));
                }
            }
            Ok(ScheduleWritten::Duplicated(copy)) => {
                let copy_id = copy.schedule.id;
                self.scheduled.upsert(copy);
                effects.extend(
                    self.scheduled
                        .update(scheduled::Event::Settled { schedule_id: id }),
                );
                if let Some(detail) = self.schedule.as_mut().filter(|d| d.schedule_id() == id) {
                    effects.extend(detail.update(schedule_detail::Event::Written { item: None }));
                }
                // The copy opens, with Back to the schedule it was made from.
                if self.tab.stack.last() == Some(&Route::Schedule(id)) {
                    self.tab.stack.push(Route::Schedule(copy_id));
                    effects.extend(self.enter());
                }
            }
            Ok(ScheduleWritten::Deleted) => {
                self.scheduled.remove(id);
                if self.tab.stack.last() == Some(&Route::Schedule(id)) {
                    self.tab.stack.pop();
                    effects.extend(self.enter());
                }
                if self
                    .schedule
                    .as_ref()
                    .is_some_and(|d| d.schedule_id() == id)
                {
                    self.schedule = None;
                }
            }
            Err(failure) => {
                effects.extend(self.scheduled.update(scheduled::Event::WriteFailed {
                    schedule_id: id,
                    failure: failure.clone(),
                }));
                if let Some(detail) = self.schedule.as_mut().filter(|d| d.schedule_id() == id) {
                    effects.extend(detail.update(schedule_detail::Event::WriteFailed { failure }));
                }
            }
        }
        effects
    }

    fn open_schedule_editor(&mut self, schedule_id: Option<String>) -> Vec<Effect> {
        let id = match schedule_id.map(|text| text.parse::<ScheduleId>()) {
            Some(Ok(id)) => Some(id),
            Some(Err(_)) => return Vec::new(),
            None => None,
        };
        let clock = self.config.clock.clone();
        let editor = match id {
            Some(id) => {
                let known = self
                    .schedule
                    .as_ref()
                    .filter(|d| d.schedule_id() == id)
                    .and_then(ScheduleDetailScreen::item)
                    .or_else(|| self.scheduled.item(id));
                ScheduleEditorScreen::edit(id, known, clock, self.timezone.clone())
            }
            None => ScheduleEditorScreen::create(clock, self.timezone.clone()),
        };
        self.push_schedule_editor(editor)
    }

    /// Push `editor` over the current route, told the connection, catalog and agent setup.
    fn push_schedule_editor(&mut self, mut editor: ScheduleEditorScreen) -> Vec<Effect> {
        editor.set_online(self.online());
        editor.set_catalog(&self.catalog);
        // Entering refreshes the editor, which asks what its allowed commands grant.
        if let Some(setup) = &self.schedule_setup {
            editor.set_setup(setup);
        }
        self.schedule_editor = Some(editor);
        self.tab.stack.push(Route::ScheduleEditor);
        self.enter()
    }

    /// An event for the editor, when it is on top.
    fn schedule_editor_intent(&mut self, event: schedule_editor::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.schedule_editor.as_mut()) {
            (Some(Route::ScheduleEditor), Some(editor)) => editor.update(event),
            _ => Vec::new(),
        }
    }

    /// An event for a schedule's detail, when it is on top.
    fn schedule_detail_intent(&mut self, event: schedule_detail::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.schedule.as_mut()) {
            (Some(Route::Schedule(id)), Some(screen)) if screen.schedule_id() == *id => {
                screen.update(event)
            }
            _ => Vec::new(),
        }
    }

    /// The intents of the schedule screens; every other intent is not one of them.
    pub(super) fn schedule_intent(&mut self, intent: Intent) -> Vec<Effect> {
        use schedule_editor::Event as E;
        match intent {
            Intent::OpenSchedule { schedule_id } => match schedule_id.parse() {
                Ok(id) => {
                    self.tab.stack.push(Route::Schedule(id));
                    self.enter()
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenScheduleEditor { schedule_id } => self.open_schedule_editor(schedule_id),
            Intent::OpenScheduleExample { example } => {
                let editor = ScheduleEditorScreen::from_example(
                    self.config.clock.clone(),
                    self.timezone.clone(),
                    example,
                );
                self.push_schedule_editor(editor)
            }
            // The list is on top, or beside an open detail.
            Intent::Scheduled { input } => match self.tab.stack.last() {
                Some(Route::Scheduled | Route::Schedule(_)) => {
                    self.scheduled.update(scheduled::Event::Input(input))
                }
                _ => Vec::new(),
            },
            Intent::SetScheduleEnabled {
                schedule_id,
                enabled,
            } => {
                let Ok(id) = schedule_id.parse::<ScheduleId>() else {
                    return Vec::new();
                };
                match self.tab.stack.last() {
                    Some(Route::Schedule(on)) if *on == id => self
                        .schedule_detail_intent(schedule_detail::Event::EnabledTapped { enabled }),
                    // The list beside an open detail toggles the other rows.
                    Some(Route::Scheduled | Route::Schedule(_)) => {
                        self.scheduled.update(scheduled::Event::ToggleTapped {
                            schedule_id: id,
                            enabled,
                        })
                    }
                    _ => Vec::new(),
                }
            }
            Intent::ApproveSchedule => {
                self.schedule_detail_intent(schedule_detail::Event::ApproveTapped)
            }
            Intent::RunScheduleNow => {
                self.schedule_detail_intent(schedule_detail::Event::RunNowTapped)
            }
            Intent::DuplicateSchedule => {
                self.schedule_detail_intent(schedule_detail::Event::DuplicateTapped)
            }
            Intent::DeleteSchedule => {
                self.schedule_detail_intent(schedule_detail::Event::DeleteTapped)
            }
            Intent::ConfirmDeleteSchedule => {
                self.schedule_detail_intent(schedule_detail::Event::DeleteConfirmed)
            }
            Intent::CancelDeleteSchedule => {
                self.schedule_detail_intent(schedule_detail::Event::DeleteCancelled)
            }
            Intent::LoadMoreScheduleRuns => {
                self.schedule_detail_intent(schedule_detail::Event::LoadMoreTapped)
            }
            Intent::ScheduleDetail {
                input: schedule_detail::ScheduleDetailInput::OpenWorktreeTerminal { checkout_id },
            } => {
                let checkout = match (self.tab.stack.last(), self.schedule.as_ref()) {
                    (Some(Route::Schedule(id)), Some(screen)) if screen.schedule_id() == *id => {
                        screen.worktree(&checkout_id).map(|(id, _)| id)
                    }
                    _ => None,
                };
                checkout.map_or_else(Vec::new, |id| self.terminals.open_shell(Some(id)))
            }
            Intent::ScheduleDetail { input } => {
                self.schedule_detail_intent(schedule_detail::Event::Input(input))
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
            Intent::SetScheduleName { name } => self.schedule_editor_intent(E::NameChanged(name)),
            Intent::SetSchedulePrompt { prompt } => {
                self.schedule_editor_intent(E::PromptChanged(prompt))
            }
            Intent::ScheduleWebhook {
                input: schedule_editor::WebhookInput::RevealDismissed,
            } => self.finish_webhook_reveal(),
            Intent::ScheduleWebhook { input } => self.schedule_editor_intent(E::Webhook(Box::new(
                schedule_editor::WebhookEvent::Input(input),
            ))),
            Intent::SetScheduleWhenBusy { when_busy } => {
                self.schedule_editor_intent(E::WhenBusySelected(when_busy))
            }
            Intent::SetScheduleDestination { destination } => {
                self.schedule_editor_intent(E::DestinationSelected(destination))
            }
            Intent::SetScheduleProject { project_id } => {
                match project_id.map(|text| text.parse()) {
                    Some(Ok(id)) => self.schedule_editor_intent(E::ProjectSelected(Some(id))),
                    Some(Err(_)) => Vec::new(),
                    None => self.schedule_editor_intent(E::ProjectSelected(None)),
                }
            }
            Intent::SetScheduleRepository { repository_id } => match repository_id.parse() {
                Ok(id) => self.schedule_editor_intent(E::RepositorySelected(id)),
                Err(_) => Vec::new(),
            },
            Intent::ToggleScheduleAdditionalRepository { repository_id } => {
                match repository_id.parse() {
                    Ok(id) => self.schedule_editor_intent(E::AdditionalRepositoryToggled(id)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::SetScheduleWorkspace { checkout_id } => {
                match checkout_id.map(|text| text.parse()) {
                    Some(Ok(id)) => self.schedule_editor_intent(E::WorkspaceSelected(Some(id))),
                    Some(Err(_)) => Vec::new(),
                    None => self.schedule_editor_intent(E::WorkspaceSelected(None)),
                }
            }
            Intent::SetScheduleBaseBranch { branch } => {
                self.schedule_editor_intent(E::BaseBranchChanged(branch))
            }
            Intent::SetScheduleDriver { driver } => {
                self.schedule_editor_intent(E::DriverSelected(driver))
            }
            Intent::SetScheduleModel { model } => {
                self.schedule_editor_intent(E::ModelSelected(model))
            }
            Intent::SetScheduleEffort { effort } => {
                self.schedule_editor_intent(E::EffortSelected(effort))
            }
            Intent::SetScheduleAccess { access } => {
                self.schedule_editor_intent(E::AccessSelected(access))
            }
            Intent::SetScheduleKind { kind } => self.schedule_editor_intent(E::KindSelected(kind)),
            Intent::SetScheduleTime { time } => self.schedule_editor_intent(E::TimeChanged(time)),
            Intent::ToggleScheduleWeekday { weekday } => {
                self.schedule_editor_intent(E::WeekdayToggled(weekday))
            }
            Intent::SetScheduleOnceDate { date } => {
                self.schedule_editor_intent(E::OnceDateChanged(date))
            }
            Intent::SetScheduleOnceTime { time } => {
                self.schedule_editor_intent(E::OnceTimeChanged(time))
            }
            Intent::SetScheduleInterval { every } => {
                self.schedule_editor_intent(E::EveryChanged(every))
            }
            Intent::SetScheduleIntervalUnit { unit } => {
                self.schedule_editor_intent(E::UnitSelected(unit))
            }
            Intent::SetScheduleCron { expression } => {
                self.schedule_editor_intent(E::CronChanged(expression))
            }
            Intent::SetScheduleTimezone { timezone } => {
                self.schedule_editor_intent(E::TimezoneChanged(timezone))
            }
            Intent::SetScheduleMisfire { policy } => {
                self.schedule_editor_intent(E::MisfireSelected(policy))
            }
            Intent::SetScheduleTimeout { minutes } => {
                self.schedule_editor_intent(E::TimeoutChanged(minutes))
            }
            Intent::SetScheduleKeepWorktrees { text } => {
                self.schedule_editor_intent(E::KeepWorktreesChanged(text))
            }
            Intent::SetScheduleKeepDays { text } => {
                self.schedule_editor_intent(E::KeepDaysChanged(text))
            }
            Intent::SetScheduleCompactBetweenRuns { enabled } => {
                self.schedule_editor_intent(E::CompactBetweenRunsChanged(enabled))
            }
            Intent::SetScheduleNotifyOnSuccess { enabled } => {
                self.schedule_editor_intent(E::NotifyOnSuccessChanged(enabled))
            }
            Intent::SetScheduleAllowedCommands { text } => {
                self.schedule_editor_intent(E::AllowedCommandsChanged(text))
            }
            Intent::SetScheduleDraftEnabled { enabled } => {
                self.schedule_editor_intent(E::EnabledChanged(enabled))
            }
            Intent::SaveSchedule => self.schedule_editor_intent(E::SaveTapped),
            _ => Vec::new(),
        }
    }
}
