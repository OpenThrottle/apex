//! Publishing a local-only repository to a forge, from its detail, and the partly finished
//! publish both Publish and New project can end in (`Conflict::PublishIncomplete`).
//!
//! Publishing creates the remote, adds `origin`, pushes and records the remote. Creating the remote
//! cannot be undone, so a failure after a step finished keeps that work: the view lists what
//! finished, and Retry asks again, which resumes.

use ot_client::Conflict;
use ot_client::domain::{PublishStep, PublishedRepository, Repository, RepositoryId};

use crate::client::{ClientFailure, PublishTarget};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::forge_picker::{ForgeEvent, ForgeFlow, ForgePicker, ForgeTabView, OwnerChoiceView};

/// What the user does in the Publish form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishInput {
    /// Show the form (the Publish button).
    Open,
    Close,
    /// Pick a forge by its id (`ForgeTabView::id`).
    SelectForge {
        forge: String,
    },
    /// Pick where to create it, by `OwnerChoiceView::id`; `None` is the default (the first, the
    /// account's own namespace).
    SelectOwner {
        owner: Option<String>,
    },
    SetName {
        text: String,
    },
    SetPrivate {
        private: bool,
    },
    /// Publish, or retry after a failure; it resumes what finished.
    Submit,
}

/// What came back for a repository's Publish.
// One event is alive at a time, and boxing the answer would only add indirection.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Forge(ForgeEvent),
    Finished {
        token: u64,
        result: Result<PublishedRepository, ClientFailure>,
    },
}

/// A publish that did some of its steps and stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Incomplete {
    pub repository_id: RepositoryId,
    pub finished: Vec<PublishStep>,
    pub failed: PublishStep,
    pub message: String,
    pub web_url: Option<String>,
}

impl Incomplete {
    pub(crate) fn from_failure(failure: &ClientFailure) -> Option<Self> {
        match failure.conflict.as_deref()? {
            Conflict::PublishIncomplete {
                repository_id,
                finished,
                failed,
                message,
                web_url,
                ..
            } => Some(Self {
                repository_id: *repository_id,
                finished: finished.clone(),
                failed: *failed,
                message: message.clone(),
                web_url: web_url.clone(),
            }),
            _ => None,
        }
    }

    /// `created_at` is where a New project was made: "Created locally at <path>, publishing
    /// failed: <why>".
    pub(crate) fn view(
        &self,
        created_at: Option<&str>,
        can_retry: bool,
        retrying: bool,
    ) -> PublishIncompleteView {
        let message = match created_at {
            Some(path) => format!(
                "Created locally at {path}, publishing failed: {}",
                self.message
            ),
            None => format!("Publishing failed: {}", self.message),
        };
        PublishIncompleteView {
            repository_id: self.repository_id.to_string(),
            message,
            finished: self.finished.iter().map(|step| done_label(*step)).collect(),
            failed: failed_label(self.failed).to_owned(),
            web_url: self.web_url.clone(),
            retry_label: "Retry publish".to_owned(),
            can_retry,
            retrying,
            open_label: "Open it".to_owned(),
        }
    }
}

fn done_label(step: PublishStep) -> String {
    let text = step.done();
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

const fn failed_label(step: PublishStep) -> &'static str {
    match step {
        PublishStep::CreateRemote => "Creating the remote",
        PublishStep::AddOrigin => "Adding origin",
        PublishStep::Push => "Pushing the branch",
        PublishStep::Register => "Registering the repository",
    }
}

/// A publish that stopped part way, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishIncompleteView {
    /// The repository that was made (or is being published).
    pub repository_id: String,
    /// "Created locally at /path, publishing failed: …" for a New project; "Publishing failed: …"
    /// for Publish.
    pub message: String,
    /// The steps that finished, as sentences: "Remote created", "Origin added".
    pub finished: Vec<String>,
    /// The step that failed: "Pushing the branch".
    pub failed: String,
    /// The remote's page, once it exists.
    pub web_url: Option<String>,
    /// "Retry publish".
    pub retry_label: String,
    pub can_retry: bool,
    pub retrying: bool,
    /// "Open it": go to the local repository (New project only).
    pub open_label: String,
}

/// The Publish form on a repository's detail, for a repository with no remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishView {
    /// "Publish": the button that shows the form.
    pub button_label: String,
    /// The form is showing.
    pub open: bool,
    pub title: String,
    pub forges: Vec<ForgeTabView>,
    pub forges_loading: bool,
    /// The picked forge's id.
    pub forge: Option<String>,
    pub owners: Vec<OwnerChoiceView>,
    pub owners_loading: bool,
    /// The owner shown: the picked one, else the first.
    pub owner: Option<String>,
    pub name: String,
    pub private: bool,
    /// "Private".
    pub private_label: String,
    /// "Publish", or "Retry publish" after a partial failure.
    pub submit_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub publishing: bool,
    pub incomplete: Option<PublishIncompleteView>,
    pub error: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Publish {
    repository_id: RepositoryId,
    online: bool,
    open: bool,
    picker: ForgePicker,
    name: Option<String>,
    private: bool,
    token: u64,
    publishing: bool,
    error: Option<String>,
    incomplete: Option<Incomplete>,
    published: Option<PublishedRepository>,
}

impl Publish {
    pub(crate) fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            online: false,
            open: false,
            picker: ForgePicker::new(ForgeFlow::Publish(repository_id), true),
            name: None,
            private: true,
            token: 0,
            publishing: false,
            error: None,
            incomplete: None,
            published: None,
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.publishing = false;
        }
    }

    /// The published repository, once, for the app to put in its catalog.
    pub(crate) fn take_published(&mut self) -> Option<PublishedRepository> {
        self.published.take()
    }

    /// Only a repository with no remote can be published.
    fn available(repository: Option<&Repository>) -> bool {
        repository.is_some_and(|r| r.remote_url.is_none() && r.archived_at.is_none())
    }

    pub(crate) fn input(
        &mut self,
        input: PublishInput,
        repository: Option<&Repository>,
    ) -> Vec<Effect> {
        if !Self::available(repository) {
            return Vec::new();
        }
        match input {
            PublishInput::Open => {
                if !self.online {
                    return Vec::new();
                }
                self.open = true;
                self.error = None;
                self.picker.load()
            }
            PublishInput::Close => {
                self.open = false;
                self.error = None;
                Vec::new()
            }
            PublishInput::SelectForge { forge } => match forge.parse() {
                Ok(kind) => self.picker.select(Some(kind)),
                Err(_) => Vec::new(),
            },
            PublishInput::SelectOwner { owner } => {
                self.picker.select_owner(owner);
                Vec::new()
            }
            PublishInput::SetName { text } => {
                self.name = Some(text);
                Vec::new()
            }
            PublishInput::SetPrivate { private } => {
                self.private = private;
                Vec::new()
            }
            PublishInput::Submit => self.submit(repository),
        }
    }

    fn shown_name(&self, repository: Option<&Repository>) -> String {
        self.name
            .clone()
            .or_else(|| repository.map(|r| r.name.clone()))
            .unwrap_or_default()
    }

    fn submit_block(&self, repository: Option<&Repository>) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.publishing {
            Some("Publishing…".to_owned())
        } else if self.picker.selected().is_none() {
            Some("Pick a forge".to_owned())
        } else if self.shown_name(repository).trim().is_empty() {
            Some("Enter a name".to_owned())
        } else {
            None
        }
    }

    fn submit(&mut self, repository: Option<&Repository>) -> Vec<Effect> {
        if self.submit_block(repository).is_some() {
            return Vec::new();
        }
        let Some(kind) = self.picker.selected() else {
            return Vec::new();
        };
        self.token += 1;
        self.publishing = true;
        self.error = None;
        vec![Effect::PublishRepository {
            flow: ForgeFlow::Publish(self.repository_id),
            token: self.token,
            repository_id: self.repository_id,
            target: PublishTarget {
                kind,
                host: None,
                owner: self.picker.chosen_owner().map(str::to_owned),
                name: self
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
                private: Some(self.private),
            },
        }]
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Forge(event) => self.picker.update(event),
            Event::Finished { token, result } if token == self.token => {
                self.publishing = false;
                match result {
                    Ok(published) => {
                        self.open = false;
                        self.error = None;
                        self.incomplete = None;
                        self.published = Some(published);
                    }
                    Err(failure) => match Incomplete::from_failure(&failure) {
                        Some(incomplete) => {
                            self.error = None;
                            self.incomplete = Some(incomplete);
                        }
                        None => self.error = failure.display(),
                    },
                }
                Vec::new()
            }
            Event::Finished { .. } => Vec::new(),
        }
    }

    /// `None` for a repository that already has a remote (or is archived): nothing to publish.
    pub(crate) fn view(&self, repository: Option<&Repository>) -> Option<PublishView> {
        if !Self::available(repository) {
            return None;
        }
        let block = self.submit_block(repository);
        let incomplete = self
            .incomplete
            .as_ref()
            .map(|incomplete| incomplete.view(None, block.is_none(), self.publishing));
        Some(PublishView {
            button_label: "Publish".to_owned(),
            open: self.open,
            title: "Publish".to_owned(),
            forges: self.picker.tabs(),
            forges_loading: self.picker.probing(),
            forge: self.picker.selected().map(|k| k.as_str().to_owned()),
            owners: self.picker.owner_views(true),
            owners_loading: self.picker.owners_loading(),
            owner: self.picker.shown_owner().map(str::to_owned),
            name: self.shown_name(repository),
            private: self.private,
            private_label: "Private".to_owned(),
            submit_label: if self.incomplete.is_some() {
                "Retry publish"
            } else {
                "Publish"
            }
            .to_owned(),
            can_submit: block.is_none(),
            submit_disabled_reason: block,
            publishing: self.publishing,
            incomplete,
            error: self.error.clone().or_else(|| self.picker.error()),
        })
    }
}
