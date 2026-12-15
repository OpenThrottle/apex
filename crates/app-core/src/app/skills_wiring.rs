//! The app's wiring of the Skills list and a skill's page (plan 01a256a6): what reaches the model
//! ([`crate::skill_library`]), and the navigation between the two.

use ot_client::domain::RepositoryId;

use super::{App, Route};
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::skill_library::{self, SkillLibraryInput, SkillPageView};
use crate::stepper::{StepDirection, StepperView};
use crate::toasts::Toast;

impl App {
    pub(super) fn skill_library_event(&mut self, event: skill_library::Event) -> Vec<Effect> {
        self.skill_library.update(event, &self.catalog)
    }

    pub(super) fn skill_page_view(&self, name: &str) -> SkillPageView {
        self.skill_library.page_view(
            name,
            &self.catalog,
            &self.skill_thread_repository(name),
            self.config.clock.now_ms(),
        )
    }

    /// The repository a thread with the skill starts in, or why none can: one that carries it,
    /// else the one the composer works in, which is the last one used before a thread is open.
    fn skill_thread_repository(&self, name: &str) -> Result<RepositoryId, String> {
        self.skill_library.thread_repository(
            name,
            &self.catalog,
            self.composer.start_repository(),
            |id| self.composer.can_start_in(id),
        )
    }

    fn start_skill_thread(&mut self, name: &str) -> Vec<Effect> {
        let Ok(repository) = self.skill_thread_repository(name) else {
            return Vec::new();
        };
        let mut effects = self.open_chat_focused(None, true);
        effects.extend(self.composer.start_with_command(name, repository));
        effects
    }

    /// An intent for the Skills list or a skill's page.
    pub(super) fn skill_library_intent(&mut self, input: SkillLibraryInput) -> Vec<Effect> {
        match (self.tab.stack.last(), input) {
            (Some(Route::Skills), SkillLibraryInput::Open { name }) => {
                if !self.skill_library.knows(&name) {
                    return Vec::new();
                }
                self.tab.stack.push(Route::SkillPage(name));
                self.enter()
            }
            (Some(Route::SkillPage(name)), SkillLibraryInput::Step { direction }) => {
                let names = self.skill_library.ordered_names(&self.catalog);
                let stepper = names
                    .iter()
                    .position(|n| n == name)
                    .and_then(|at| StepperView::around(&names, at, "K", "J"));
                let next = stepper.and_then(|stepper| match direction {
                    StepDirection::Previous => stepper.prev_id,
                    StepDirection::Next => stepper.next_id,
                });
                let Some(next) = next else {
                    return Vec::new();
                };
                if let Some(top) = self.tab.stack.last_mut() {
                    *top = Route::SkillPage(next);
                }
                self.enter()
            }
            (
                Some(Route::Skills | Route::SkillPage(_)),
                SkillLibraryInput::StartThread { name },
            ) => self.start_skill_thread(&name),
            (Some(Route::Skills | Route::SkillPage(_)), input) => {
                self.skill_library_event(skill_library::Event::Input(input))
            }
            _ => Vec::new(),
        }
    }

    /// Hiding or showing a skill failed: Settings shows it in its own block, a Skills screen in a
    /// toast.
    pub(super) fn skill_write_failed(&self, failure: &ClientFailure) -> Vec<Effect> {
        match self.tab.stack.last() {
            Some(Route::Skills | Route::SkillPage(_)) => vec![Effect::Toast(Toast::error_from(
                "Could not change the skill",
                failure,
            ))],
            _ => Vec::new(),
        }
    }
}
