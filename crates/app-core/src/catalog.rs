//! The projects and repositories the app knows, loaded once and shared: every screen that shows a
//! project's badge or a repository's name (plan rows, plan detail, the project and repository
//! screens, the pickers) reads them from here, so a rename shows up everywhere at once.
//!
//! Archived repositories are loaded too (`repository.list(include_archived)`): the repositories
//! list hides them behind a toggle, and a plan that ran in one still names it. Archived projects
//! are loaded the same way: every list and picker reads [`Catalog::projects`], which leaves them
//! out, and a lookup by id ([`Catalog::project`]) still finds one, so its threads and plans keep
//! its name.

use ot_client::domain::{Project, ProjectId, Repository, RepositoryId};
use ot_client::{ProjectSummary, RepositoryActivity};
use serde::{Deserialize, Serialize};

use crate::client::ClientFailure;

/// What the offline cache keeps of the catalog.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    pub projects: Vec<ProjectSummary>,
    pub repositories: Vec<Repository>,
    /// Per repository: its checkout counts and open plans (`repository.activity`). Empty until
    /// loaded, and when the daemon could not say.
    #[serde(default)]
    pub activity: Vec<RepositoryActivity>,
    /// The daemon's name as every device shows it; `None` until it has said (or from an older
    /// daemon).
    #[serde(default)]
    pub environment: Option<ot_client::Environment>,
}

/// What can happen to the catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Loaded {
        projects: Vec<ProjectSummary>,
        repositories: Vec<Repository>,
    },
    /// `repository.activity` answered; empty when it failed (the catalog itself loaded).
    ActivityLoaded {
        activity: Vec<RepositoryActivity>,
    },
    /// `environment.get` answered (plan 01a2a1cb, R10); not sent when it failed.
    EnvironmentLoaded {
        environment: ot_client::Environment,
    },
    LoadFailed {
        failure: ClientFailure,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    data: CatalogSnapshot,
    /// Loaded from the daemon (not just restored from the cache) at least once since connecting.
    fresh: bool,
    error: Option<String>,
}

impl Catalog {
    pub(crate) fn restore(&mut self, snapshot: CatalogSnapshot) {
        self.data = snapshot;
        self.fresh = false;
    }

    pub(crate) fn snapshot(&self) -> CatalogSnapshot {
        self.data.clone()
    }

    pub(crate) fn update(&mut self, event: Event) {
        match event {
            Event::Loaded {
                mut projects,
                mut repositories,
            } => {
                projects.sort_by_key(|p| p.project.name.to_lowercase());
                repositories.sort_by_key(|r| r.name.to_lowercase());
                self.data = CatalogSnapshot {
                    projects,
                    repositories,
                    activity: std::mem::take(&mut self.data.activity),
                    environment: self.data.environment.take(),
                };
                self.fresh = true;
                self.error = None;
            }
            Event::ActivityLoaded { activity } => self.data.activity = activity,
            Event::EnvironmentLoaded { environment } => self.data.environment = Some(environment),
            Event::LoadFailed { failure } => self.error = failure.display(),
        }
    }

    /// Forget that the data is current, as the connection drops.
    pub(crate) fn mark_stale(&mut self) {
        self.fresh = false;
    }

    /// From the cache or the daemon is unreachable: what is shown may be out of date.
    pub(crate) const fn is_stale(&self) -> bool {
        !self.fresh
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// This daemon's name as every device shows it, once known.
    pub(crate) const fn environment(&self) -> Option<&ot_client::Environment> {
        self.data.environment.as_ref()
    }

    /// The projects to list and pick from: pinned ones first, each part by name. Archived ones
    /// are left out.
    pub(crate) fn projects(&self) -> Vec<&ProjectSummary> {
        let mut projects: Vec<&ProjectSummary> = self
            .data
            .projects
            .iter()
            .filter(|p| p.project.archived_at.is_none())
            .collect();
        projects.sort_by_key(|p| p.project.pinned_at.is_none());
        projects
    }

    /// [`Self::projects`] for a picker that already holds `current`: that one stays in it even
    /// when it is archived, so the choice does not read as none.
    pub(crate) fn projects_and(&self, current: Option<ProjectId>) -> Vec<&ProjectSummary> {
        let mut projects = self.projects();
        projects.extend(
            current
                .and_then(|id| self.project(id))
                .filter(|p| p.project.archived_at.is_some()),
        );
        projects
    }

    /// Every project by name, archived ones included.
    pub(crate) fn all_projects(&self) -> &[ProjectSummary] {
        &self.data.projects
    }

    pub(crate) fn repositories(&self) -> &[Repository] {
        &self.data.repositories
    }

    /// A repository's checkout counts and open plans, once loaded.
    pub(crate) fn repository_activity(&self, id: RepositoryId) -> Option<&RepositoryActivity> {
        self.data.activity.iter().find(|a| a.repository_id == id)
    }

    pub(crate) fn project(&self, id: ProjectId) -> Option<&ProjectSummary> {
        self.data.projects.iter().find(|p| p.project.id == id)
    }

    pub(crate) fn repository(&self, id: RepositoryId) -> Option<&Repository> {
        self.data.repositories.iter().find(|r| r.id == id)
    }

    /// A plan's repository is stored as text; one that does not parse is no repository.
    pub(crate) fn repository_by_text(&self, id: &str) -> Option<&Repository> {
        self.repository(id.parse().ok()?)
    }

    /// The project's repositories by name, archived ones included.
    pub(crate) fn project_repositories(&self, id: ProjectId) -> Vec<&Repository> {
        let Some(summary) = self.project(id) else {
            return Vec::new();
        };
        self.data
            .repositories
            .iter()
            .filter(|r| summary.repository_ids.contains(&r.id))
            .collect()
    }

    /// The projects a repository is linked to, by name.
    pub(crate) fn projects_of(&self, repository: RepositoryId) -> Vec<&Project> {
        self.data
            .projects
            .iter()
            .filter(|p| p.repository_ids.contains(&repository))
            .map(|p| &p.project)
            .collect()
    }

    /// The project a repository follows for settings: the first by name, ignoring case, then by
    /// id, that holds it, as the store decides it (`project_followed_by`).
    pub(crate) fn project_followed_by(&self, repository: RepositoryId) -> Option<&Project> {
        self.projects_of(repository)
            .into_iter()
            .min_by_key(|p| (p.name.to_ascii_lowercase(), p.id))
    }

    /// Replace one project in place (a write answered with the project), keeping the order.
    pub(crate) fn put_project(&mut self, summary: ProjectSummary) {
        match self
            .data
            .projects
            .iter_mut()
            .find(|p| p.project.id == summary.project.id)
        {
            Some(slot) => *slot = summary,
            None => self.data.projects.push(summary),
        }
        self.data
            .projects
            .sort_by_key(|p| p.project.name.to_lowercase());
    }

    pub(crate) fn remove_project(&mut self, id: ProjectId) {
        self.data.projects.retain(|p| p.project.id != id);
    }

    pub(crate) fn put_repository(&mut self, repository: Repository) {
        match self
            .data
            .repositories
            .iter_mut()
            .find(|r| r.id == repository.id)
        {
            Some(slot) => *slot = repository,
            None => self.data.repositories.push(repository),
        }
        self.data
            .repositories
            .sort_by_key(|r| r.name.to_lowercase());
    }

    pub(crate) fn remove_repository(&mut self, id: RepositoryId) {
        self.data.repositories.retain(|r| r.id != id);
        for project in &mut self.data.projects {
            project.repository_ids.retain(|r| *r != id);
        }
    }
}
