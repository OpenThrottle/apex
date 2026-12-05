//! Projects (ADR-25): the list, and a project's detail with its badge, description, linked
//! repositories (link and unlink) and the plans in it. Editing is [`crate::project_editor`].
//!
//! Both read the projects from the app's [`Catalog`]; the detail adds the project's plans, which
//! it loads itself (`plan.page` filtered to the project).

use ot_client::domain::{PlanListItem, ProjectId, Repository, RepositoryId};

use crate::app::Intent;
use crate::badge::{ProjectBadge, badge_of};
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::effect::Effect;
use crate::plans::{PlanRowView, plan_row};
use crate::project_folders::{self, ProjectFolders, ProjectFoldersView, missing_repositories};
use crate::toasts::{RetryTarget, Toast};

/// One write to a project's repositories, or to the project itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectWrite {
    Link(RepositoryId),
    Unlink(RepositoryId),
    Delete,
}

/// One project row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRowView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub description: Option<String>,
    /// e.g. "2 repositories".
    pub repositories_label: String,
    /// e.g. "5 plans".
    pub plans_label: String,
}

/// The projects list, ready to draw. Open one with `Intent::OpenProject`; start a new one with
/// `Intent::OpenProjectEditor` and no id.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectsView {
    /// By name.
    pub rows: Vec<ProjectRowView>,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// The projects list's view: it has no state of its own.
pub(crate) fn list_view(catalog: &Catalog, online: bool) -> ProjectsView {
    let rows: Vec<ProjectRowView> = catalog
        .projects()
        .iter()
        .map(|p| ProjectRowView {
            id: p.project.id.to_string(),
            name: p.project.name.clone(),
            badge: badge_of(&p.project),
            description: p.project.description.clone(),
            repositories_label: count_of(
                p.repository_ids.len() as u32,
                "repository",
                "repositories",
            ),
            plans_label: count_of(p.plan_count, "plan", "plans"),
        })
        .collect();
    let empty_message = rows.is_empty().then(|| {
        if catalog.is_stale() {
            "Loading projects…".to_owned()
        } else {
            "No projects yet. Create one to group repositories and plans.".to_owned()
        }
    });
    ProjectsView {
        rows,
        can_create: online,
        create_disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
        empty_message,
        stale: !online,
        banner_tone: if catalog.error().is_some() {
            Tone::Danger
        } else {
            Tone::Neutral
        },
        banner: catalog.error().map(str::to_owned),
    }
}

/// What can happen to a project's detail.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    PlansLoaded {
        project_id: ProjectId,
        items: Vec<PlanListItem>,
    },
    LoadFailed {
        project_id: ProjectId,
        failure: ClientFailure,
    },
    LinkTapped {
        repository_id: RepositoryId,
    },
    UnlinkTapped {
        repository_id: RepositoryId,
    },
    DeleteTapped,
    WriteFailed {
        failure: ClientFailure,
    },
    /// A write went through (the app has already put the answer in the catalog).
    Written,
    /// The project's folders (OT plan a2a61f62).
    Folders(project_folders::Event),
}

/// A repository linked to the project, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRepositoryRowView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub archived: bool,
    /// The checkout's folder is gone (OT plan a2a61f62): it is not offered in any picker.
    pub missing: bool,
    /// "Missing" when it is.
    pub missing_label: Option<String>,
    pub can_unlink: bool,
    pub unlink_disabled_reason: Option<String>,
}

/// A repository that could be linked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryChoiceView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
}

impl RepositoryChoiceView {
    pub(crate) fn of(repository: &Repository) -> Self {
        Self {
            id: repository.id.to_string(),
            name: repository.name.clone(),
            remote_url: repository.remote_url.clone(),
        }
    }
}

/// A project's detail, ready to draw. Edit it with `Intent::OpenProjectEditor`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDetailView {
    pub project_id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub description: Option<String>,
    /// By name, archived ones included (a link outlives archiving).
    pub repositories: Vec<ProjectRepositoryRowView>,
    /// Active repositories not yet linked: what "Link a repository" offers.
    pub linkable_repositories: Vec<RepositoryChoiceView>,
    /// The project's folders and how to change them (OT plan a2a61f62).
    pub folders: ProjectFoldersView,
    pub can_link: bool,
    pub link_disabled_reason: Option<String>,
    /// The project's plans, newest first (the first page).
    pub plans: Vec<PlanRowView>,
    /// e.g. "5 plans": every plan in the project, not just the loaded rows.
    pub plans_label: String,
    pub can_edit: bool,
    pub edit_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

#[derive(Debug)]
pub struct ProjectDetailScreen {
    project_id: ProjectId,
    plans: Option<Vec<PlanListItem>>,
    loading: bool,
    /// The write in flight.
    writing: Option<ProjectWrite>,
    online: bool,
    error: Option<String>,
    folders: ProjectFolders,
}

impl ProjectDetailScreen {
    #[must_use]
    pub const fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            plans: None,
            loading: false,
            writing: None,
            online: false,
            error: None,
            folders: ProjectFolders::new(project_id),
        }
    }

    /// Whether the shell can open a native folder panel on the machine the daemon runs on.
    pub(crate) const fn set_same_host(&mut self, same_host: bool) {
        self.folders.set_same_host(same_host);
    }

    #[must_use]
    pub const fn project_id(&self) -> ProjectId {
        self.project_id
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.writing = None;
        }
        self.folders.set_online(online);
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        let mut effects = vec![Effect::LoadProjectPlans {
            project_id: self.project_id,
        }];
        effects.extend(self.folders.update(project_folders::Event::Load));
        effects
    }

    fn write_block(&self, exists: bool) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !exists {
            Some("The project has not loaded".to_owned())
        } else if self.writing.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    /// How many of the project's loaded plans run in `repository`.
    fn running_in(&self, repository: RepositoryId) -> u32 {
        let text = repository.to_string();
        self.plans
            .iter()
            .flatten()
            .filter(|item| item.plan.repository_id.as_deref() == Some(text.as_str()))
            .count() as u32
    }

    fn unlink_block(&self, exists: bool, repository: RepositoryId) -> Option<String> {
        self.write_block(exists)
            .or_else(|| match self.running_in(repository) {
                0 => None,
                1 => Some(
                    "A plan in this project runs in it. Change its repository first.".to_owned(),
                ),
                n => Some(format!(
                    "{n} plans in this project run in it. Change their repository first."
                )),
            })
    }

    /// `exists`: the project is in the catalog.
    pub(crate) fn update(&mut self, event: Event, exists: bool) -> Vec<Effect> {
        let write = |this: &mut Self, write: ProjectWrite| {
            this.writing = Some(write.clone());
            vec![Effect::WriteProject {
                project_id: this.project_id,
                write,
            }]
        };
        match event {
            Event::Opened | Event::Refresh => self.load(),
            Event::PlansLoaded { project_id, items } if project_id == self.project_id => {
                self.loading = false;
                self.error = None;
                self.plans = Some(items);
                Vec::new()
            }
            Event::LoadFailed {
                project_id,
                failure,
            } if project_id == self.project_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::LinkTapped { repository_id } => {
                if self.write_block(exists).is_some() {
                    return Vec::new();
                }
                write(self, ProjectWrite::Link(repository_id))
            }
            Event::UnlinkTapped { repository_id } => {
                if self.unlink_block(exists, repository_id).is_some() {
                    return Vec::new();
                }
                write(self, ProjectWrite::Unlink(repository_id))
            }
            Event::DeleteTapped => {
                if self.write_block(exists).is_some() {
                    return Vec::new();
                }
                write(self, ProjectWrite::Delete)
            }
            Event::WriteFailed { failure } => {
                let Some(write) = self.writing.take() else {
                    return Vec::new();
                };
                let (title, retry) = match write {
                    ProjectWrite::Link(repository_id) => (
                        "Could not link the repository",
                        Some(Intent::LinkRepository {
                            repository_id: repository_id.to_string(),
                        }),
                    ),
                    ProjectWrite::Unlink(repository_id) => (
                        "Could not unlink the repository",
                        Some(Intent::UnlinkRepository {
                            repository_id: repository_id.to_string(),
                        }),
                    ),
                    ProjectWrite::Delete => ("Could not delete the project", None),
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::Project(self.project_id),
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
            Event::Written => {
                self.writing = None;
                self.load()
            }
            Event::Folders(event) => self.folders.update(event),
            Event::PlansLoaded { .. } | Event::LoadFailed { .. } => Vec::new(),
        }
    }

    pub(crate) fn view(&self, catalog: &Catalog) -> ProjectDetailView {
        let summary = catalog.project(self.project_id);
        let exists = summary.is_some();
        let block = self.write_block(exists);
        let not_found = !exists && !catalog.is_stale();
        let linked = catalog.project_repositories(self.project_id);
        let missing = missing_repositories(self.folders.checkouts());
        let repositories = linked
            .iter()
            .map(|r| {
                let reason = self.unlink_block(exists, r.id);
                ProjectRepositoryRowView {
                    id: r.id.to_string(),
                    name: r.name.clone(),
                    remote_url: r.remote_url.clone(),
                    archived: r.archived_at.is_some(),
                    missing: missing.contains(&r.id),
                    missing_label: missing.contains(&r.id).then(|| "Missing".to_owned()),
                    can_unlink: reason.is_none(),
                    unlink_disabled_reason: reason,
                }
            })
            .collect();
        let linkable_repositories: Vec<RepositoryChoiceView> = catalog
            .repositories()
            .iter()
            .filter(|r| {
                r.archived_at.is_none()
                    && !missing.contains(&r.id)
                    && !linked.iter().any(|l| l.id == r.id)
            })
            .map(RepositoryChoiceView::of)
            .collect();
        let link_block = block.clone().or_else(|| {
            linkable_repositories
                .is_empty()
                .then(|| "Every repository is already linked".to_owned())
        });
        ProjectDetailView {
            project_id: self.project_id.to_string(),
            name: summary.map_or_else(
                || {
                    if not_found {
                        "Project".to_owned()
                    } else {
                        "Loading…".to_owned()
                    }
                },
                |s| s.project.name.clone(),
            ),
            badge: summary.map_or_else(
                || ProjectBadge {
                    abbreviation: String::new(),
                    color_hex: "#9E9E9E".to_owned(),
                    text_color_hex: "#FFFFFF".to_owned(),
                    avatar: None,
                },
                |s| badge_of(&s.project),
            ),
            description: summary.and_then(|s| s.project.description.clone()),
            repositories,
            can_link: link_block.is_none(),
            link_disabled_reason: link_block,
            linkable_repositories,
            folders: self.folders.view(catalog),
            plans: self
                .plans
                .iter()
                .flatten()
                .map(|item| plan_row(item, catalog))
                .collect(),
            plans_label: count_of(summary.map_or(0, |s| s.plan_count), "plan", "plans"),
            can_edit: block.is_none(),
            edit_disabled_reason: block.clone(),
            can_delete: block.is_none(),
            delete_disabled_reason: block,
            working: self.writing.is_some(),
            loading: self.loading,
            stale: !self.online,
            banner_tone: if self.error.is_some() || not_found {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: if not_found {
                Some("That project no longer exists".to_owned())
            } else {
                self.error.clone()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::ProjectSummary;
    use ot_client::domain::{Plan, UnixMillis};

    use super::*;
    use crate::testing::plan;

    fn repo(name: &str, archived: bool) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: archived.then_some(UnixMillis(2)),
        }
    }

    fn summary(name: &str, repositories: &[&Repository], plans: u32) -> ProjectSummary {
        ProjectSummary {
            project: ot_client::domain::Project {
                id: ProjectId::new_v7(),
                name: name.to_owned(),
                description: Some("About".to_owned()),
                abbreviation: None,
                color: ot_client::domain::project_color_for(name),
                avatar_version: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
            },
            repository_ids: repositories.iter().map(|r| r.id).collect(),
            plan_count: plans,
        }
    }

    fn catalog(projects: Vec<ProjectSummary>, repositories: Vec<Repository>) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects,
            repositories,
        });
        catalog
    }

    fn plan_in(project: ProjectId, repository: Option<RepositoryId>) -> PlanListItem {
        let mut p: Plan = plan("p", ot_client::domain::WorkStatus::Pending, 1);
        p.project_id = Some(project);
        p.repository_id = repository.map(|r| r.to_string());
        PlanListItem {
            plan: p,
            tasks: Vec::new(),
            task_titles: Vec::new(),
            latest_run: None,
        }
    }

    #[test]
    fn the_list_has_a_badge_and_counts_per_project() {
        let apex = repo("apex", false);
        let p = summary("OpenThrottle Apex", &[&apex], 3);
        let view = list_view(&catalog(vec![p], vec![apex]), true);
        let row = &view.rows[0];
        assert_eq!(row.badge.abbreviation, "OA");
        assert_eq!(row.repositories_label, "1 repository");
        assert_eq!(row.plans_label, "3 plans");
        assert!(view.can_create);
        assert!(!list_view(&Catalog::default(), false).can_create);
    }

    #[test]
    fn the_detail_offers_unlinked_active_repositories_and_blocks_unlinking_a_repository_in_use() {
        let (apex, other, old) = (repo("apex", false), repo("other", false), repo("old", true));
        let p = summary("P", &[&apex], 2);
        let id = p.project.id;
        let catalog = catalog(vec![p], vec![apex.clone(), other.clone(), old]);
        let mut screen = ProjectDetailScreen::new(id);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::Opened, true),
            [
                Effect::LoadProjectPlans { project_id: id },
                Effect::LoadProjectFolders { project_id: id }
            ]
        );
        screen.update(
            Event::PlansLoaded {
                project_id: id,
                items: vec![plan_in(id, Some(apex.id)), plan_in(id, Some(apex.id))],
            },
            true,
        );
        let view = screen.view(&catalog);
        assert_eq!(view.plans.len(), 2);
        assert_eq!(
            view.linkable_repositories
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["other"],
            "archived repositories are not offered"
        );
        assert!(view.can_link);
        let row = &view.repositories[0];
        assert!(!row.can_unlink);
        assert_eq!(
            row.unlink_disabled_reason.as_deref(),
            Some("2 plans in this project run in it. Change their repository first.")
        );
        assert_eq!(
            screen.update(
                Event::UnlinkTapped {
                    repository_id: apex.id
                },
                true
            ),
            []
        );
        assert_eq!(
            screen.update(
                Event::LinkTapped {
                    repository_id: other.id
                },
                true
            ),
            [Effect::WriteProject {
                project_id: id,
                write: ProjectWrite::Link(other.id)
            }]
        );
        assert!(screen.view(&catalog).working);
        let effects = screen.update(
            Event::WriteFailed {
                failure: ClientFailure::new(crate::client::FailureKind::Conflict, "refused"),
            },
            true,
        );
        assert_eq!(screen.view(&catalog).banner, None);
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not link the repository", "refused").with_retry(
                    "Retry",
                    Intent::LinkRepository {
                        repository_id: other.id.to_string()
                    },
                    RetryTarget::Project(screen.project_id())
                )
            )]
        );
    }

    #[test]
    fn a_project_that_is_gone_says_so_once_the_catalog_is_current() {
        let mut catalog = catalog(Vec::new(), Vec::new());
        let screen = ProjectDetailScreen::new(ProjectId::new_v7());
        assert_eq!(
            screen.view(&catalog).banner.as_deref(),
            Some("That project no longer exists")
        );
        catalog.mark_stale();
        assert_eq!(screen.view(&catalog).name, "Loading…");
    }
}
