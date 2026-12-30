//! The app's wiring of a repository page's Loop validation section (decision 12 of the
//! per-repository loop commands plan): which repository it is for, what reaches it, and the view.
//! The model is [`crate::loop_validation`].

use ot_client::domain::RepositoryId;

use super::{App, Route};
use crate::effect::Effect;
use crate::loop_validation::{self, LoopValidation, LoopValidationInput, LoopValidationView};

impl App {
    /// The section follows the repository page on top: a model for it, asked for its lists once
    /// per connection.
    pub(super) fn loop_validation_sync(&mut self) -> Vec<Effect> {
        let Some(Route::Repository(id)) = self.tab.stack.last().cloned() else {
            return Vec::new();
        };
        let online = self.online();
        if self
            .loop_validation
            .as_ref()
            .map(LoopValidation::repository_id)
            != Some(id)
        {
            self.loop_validation = Some(LoopValidation::new(id));
        }
        self.loop_validation
            .as_mut()
            .map_or_else(Vec::new, |model| model.want(online))
    }

    pub(super) fn loop_validation_event(&mut self, event: loop_validation::Event) -> Vec<Effect> {
        let online = self.online();
        self.loop_validation
            .as_mut()
            .map_or_else(Vec::new, |model| model.update(event, online))
    }

    /// Read the lists, and so the file, again: Refresh, or a daemon change.
    pub(super) fn loop_validation_refresh(&mut self) -> Vec<Effect> {
        let online = self.online();
        self.loop_validation
            .as_mut()
            .map_or_else(Vec::new, |model| model.refresh(online))
    }

    /// The daemon says a repository's settings or approvals changed.
    pub(super) fn loop_validation_changed(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        let online = self.online();
        self.loop_validation
            .as_mut()
            .map_or_else(Vec::new, |model| model.changed(repository_id, online))
    }

    pub(super) fn loop_validation_input(
        &mut self,
        repository_id: RepositoryId,
        input: LoopValidationInput,
    ) -> Vec<Effect> {
        let online = self.online();
        let actions: Vec<_> = self.actions.own(repository_id).cloned().collect();
        self.loop_validation
            .as_mut()
            .filter(|model| model.repository_id() == repository_id)
            .map_or_else(Vec::new, |model| model.input(input, &actions, online))
    }

    /// The section of a repository's page.
    pub(super) fn loop_validation_view(&self, repository_id: RepositoryId) -> LoopValidationView {
        let model;
        let model = match self
            .loop_validation
            .as_ref()
            .filter(|model| model.repository_id() == repository_id)
        {
            Some(model) => model,
            None => {
                model = LoopValidation::new(repository_id);
                &model
            }
        };
        // The user's own only: a shared action's text is not the user's until it is approved.
        let actions: Vec<_> = self.actions.own(repository_id).cloned().collect();
        model.view(&actions, self.online())
    }
}
