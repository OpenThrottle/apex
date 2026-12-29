//! "Add to project context…" on a thread: pick a project, and the thread is added to its context
//! as a Thread. A dialog over whatever screen the thread was on.

use ot_client::domain::{ChatId, ContextKind, NewContextItem, NewContextSource, ProjectId};

use crate::badge::{ProjectBadge, badge_of};
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;

/// What the user does in the dialog. A UI sends these through `Intent::ContextAttach`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextAttachInput {
    Pick { project_id: String },
    Confirm,
    Close,
}

/// A project the thread could be added to.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextAttachProjectView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub selected: bool,
}

/// The dialog, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextAttachView {
    pub heading: String,
    /// "“Fix login” is summarized and fed into the project's plans."
    pub message: String,
    pub projects: Vec<ContextAttachProjectView>,
    /// Said when there is no project.
    pub empty_message: Option<String>,
    pub confirm_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The dialog's model.
#[derive(Debug)]
pub(crate) struct ContextAttach {
    chat_id: ChatId,
    title: String,
    project_id: Option<ProjectId>,
    saving: bool,
    error: Option<String>,
}

impl ContextAttach {
    pub(crate) const fn new(chat_id: ChatId, title: String) -> Self {
        Self {
            chat_id,
            title,
            project_id: None,
            saving: false,
            error: None,
        }
    }

    /// The picked project, or the only one.
    fn project(&self, catalog: &Catalog) -> Option<ProjectId> {
        match self.project_id {
            Some(id) => catalog.project(id).map(|s| s.project.id),
            None => match catalog.projects().as_slice() {
                [only] => Some(only.project.id),
                _ => None,
            },
        }
    }

    pub(crate) fn pick(&mut self, project_id: &str) {
        if !self.saving {
            self.error = None;
            self.project_id = project_id.parse().ok();
        }
    }

    /// Add the thread to the picked project.
    pub(crate) fn confirm(&mut self, catalog: &Catalog, online: bool) -> Vec<Effect> {
        let Some(project_id) = self.project(catalog).filter(|_| online && !self.saving) else {
            return Vec::new();
        };
        self.saving = true;
        self.error = None;
        vec![Effect::AttachContextThread {
            item: Box::new(NewContextItem {
                owner: project_id.into(),
                kind: ContextKind::Thread,
                title: self.title.clone(),
                source: NewContextSource::Thread {
                    chat_id: self.chat_id,
                },
                feeds_plans: true,
            }),
        }]
    }

    /// Whether this dialog asked for `chat_id`.
    pub(crate) fn is_for(&self, chat_id: ChatId) -> bool {
        self.chat_id == chat_id
    }

    /// The connection broke: an answer may never come.
    pub(crate) const fn offline(&mut self) {
        self.saving = false;
    }

    pub(crate) fn failed(&mut self, failure: &ClientFailure) {
        self.saving = false;
        self.error = failure.display();
    }

    pub(crate) fn view(&self, catalog: &Catalog, online: bool) -> ContextAttachView {
        let picked = self.project(catalog);
        let block = if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.saving {
            Some("Adding…".to_owned())
        } else if picked.is_none() {
            Some("Choose a project".to_owned())
        } else {
            None
        };
        ContextAttachView {
            heading: "Add to project context".to_owned(),
            message: format!(
                "“{}” is summarized, and the summary is fed into the project's plans.",
                self.title
            ),
            projects: catalog
                .projects()
                .iter()
                .map(|s| ContextAttachProjectView {
                    id: s.project.id.to_string(),
                    name: s.project.name.clone(),
                    badge: badge_of(&s.project),
                    selected: picked == Some(s.project.id),
                })
                .collect(),
            empty_message: catalog
                .projects()
                .is_empty()
                .then(|| "There is no project yet.".to_owned()),
            confirm_label: if self.saving { "Adding…" } else { "Add" }.to_owned(),
            can_confirm: block.is_none(),
            confirm_disabled_reason: block,
            error: self.error.clone(),
        }
    }
}
