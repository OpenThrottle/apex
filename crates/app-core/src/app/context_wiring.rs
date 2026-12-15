//! The app's wiring of project context (plan 3ec070a7): what reaches an open project page's, and
//! the "Add to project context" dialog. The models are in [`crate::project_context`].

use ot_client::domain::{ChatId, ProjectId};

use super::{App, Route, in_stack};
use crate::client::ClientFailure;
use crate::conversation::ConversationScreen;
use crate::detail;
use crate::effect::Effect;
use crate::plan_context;
use crate::project_context::{self, ContextAttach, ContextAttachInput, ContextInput};
use crate::projects;
use crate::toasts::{Toast, ToastLink};

impl App {
    /// Something happened to the context of `project_id`, whose page may be open.
    pub(super) fn project_context_event(
        &mut self,
        project_id: ProjectId,
        event: project_context::Event,
    ) -> Vec<Effect> {
        let Some(screen) = self.project.as_mut().filter(|p| {
            p.project_id() == project_id
                && in_stack(&self.tab.stack, |r| *r == Route::Project(project_id))
        }) else {
            return Vec::new();
        };
        let exists = self.catalog.project(project_id).is_some();
        screen.update(projects::Event::Context { project_id, event }, exists)
    }

    /// Something happened to the context of the plan that is open, if one is.
    pub(super) fn plan_context_event(&mut self, event: plan_context::Event) -> Vec<Effect> {
        let Some(screen) = self
            .detail
            .as_mut()
            .filter(|d| in_stack(&self.tab.stack, |r| r.detail_plan() == Some(d.plan_id())))
        else {
            return Vec::new();
        };
        let plan_id = screen.plan_id();
        screen.update(detail::Event::Context { plan_id, event })
    }

    /// The context of `project_id` changed: so may that of the open plan, when it is one of its.
    pub(super) fn plan_context_of_project(&mut self, project_id: ProjectId) -> Vec<Effect> {
        let open = self.detail.as_ref().and_then(|d| d.plan());
        if open.and_then(|plan| plan.project_id) == Some(project_id) {
            self.plan_context_event(plan_context::Event::Load)
        } else {
            Vec::new()
        }
    }

    /// The user did something in the context of the project on top.
    pub(super) fn project_context_input(&mut self, input: ContextInput) -> Vec<Effect> {
        let Some(project_id) = self.project.as_ref().map(|p| p.project_id()) else {
            return Vec::new();
        };
        let repositories = self
            .catalog
            .project_repositories(project_id)
            .into_iter()
            .filter(|r| r.archived_at.is_none())
            .map(|r| r.id)
            .collect();
        self.project_intent(projects::Event::Context {
            project_id,
            event: project_context::Event::Input {
                input,
                repositories,
            },
        })
    }

    /// Ask which project's context to add `chat_id` to.
    pub(super) fn open_context_attach(&mut self, chat_id: ChatId) -> Vec<Effect> {
        let title = self
            .chat_list
            .chat(chat_id)
            .map(|row| row.chat.title.clone())
            .or_else(|| {
                self.conversation
                    .as_ref()
                    .and_then(ConversationScreen::chat)
                    .filter(|chat| chat.id == chat_id)
                    .map(|chat| chat.title.clone())
            })
            .unwrap_or_else(|| "Thread".to_owned());
        self.context_attach = Some(ContextAttach::new(chat_id, title));
        // The dialog lists the projects.
        self.load_catalog()
    }

    pub(super) fn context_attach_input(&mut self, input: &ContextAttachInput) -> Vec<Effect> {
        let online = self.online();
        let Some(dialog) = self.context_attach.as_mut() else {
            return Vec::new();
        };
        match input {
            ContextAttachInput::Pick { project_id } => {
                dialog.pick(project_id);
                Vec::new()
            }
            ContextAttachInput::Confirm => dialog.confirm(&self.catalog, online),
            ContextAttachInput::Close => {
                self.context_attach = None;
                Vec::new()
            }
        }
    }

    /// A thread was added to a project's context, or not.
    pub(super) fn context_attached(
        &mut self,
        chat_id: ChatId,
        project_id: ProjectId,
        outcome: Result<(), ClientFailure>,
    ) -> Vec<Effect> {
        let open = self
            .context_attach
            .as_mut()
            .filter(|dialog| dialog.is_for(chat_id));
        match (outcome, open) {
            (Ok(()), open) => {
                if open.is_some() {
                    self.context_attach = None;
                }
                let mut toast = Toast::success("Added to project context")
                    .with_key("context-attached")
                    .with_link("Open project", ToastLink::Project(project_id));
                if let Some(summary) = self.catalog.project(project_id) {
                    toast = toast.with_body(summary.project.name.clone());
                }
                vec![Effect::Toast(toast)]
            }
            (Err(failure), Some(dialog)) => {
                dialog.failed(&failure);
                Vec::new()
            }
            (Err(failure), None) => Toast::action_failed("Could not add the thread", &failure),
        }
    }
}
