//! Repositories (ADR-25): the list, with archived ones behind a toggle, and a repository's detail
//! with its checkouts, the projects it is in, rename, archive, unarchive and delete.
//!
//! Both read the repositories from the app's [`Catalog`]; the detail adds the checkouts it loads
//! itself (`checkout.list`), with their busy state.

use ot_client::domain::{Checkout, Repository, RepositoryId, RepositoryPatch};

use crate::actions::{self, ActionsSettingsView};
use crate::add_repository::{AddActionView, AddRepositoryView, add_actions};
use crate::app::Intent;
use crate::badge::{ProjectBadge, ProjectRefView, badge_of};
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, checkout_kind_label, checkout_kind_rank, count_of};
use crate::effect::Effect;
use crate::mcp_settings::McpRepositoryView;
use crate::publish::{self, Publish, PublishInput, PublishView};
use crate::toasts::{RetryTarget, Toast};

/// One write to a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositoryWrite {
    Rename(String),
    Archive,
    Unarchive,
    Delete,
}

impl RepositoryWrite {
    /// The `repository.update` patch for a rename.
    pub(crate) fn patch(name: &str) -> RepositoryPatch {
        RepositoryPatch {
            name: Some(name.to_owned()),
            ..RepositoryPatch::default()
        }
    }
}

/// What can happen to the repositories list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListEvent {
    SetShowArchived(bool),
}

/// One repository row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoryRowView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    /// The one muted line under the name: "github.com · main · 10 projects". The host is "Local" when
    /// there is no remote, and the project count is left out when it is in none.
    pub meta: String,
    /// The badges of the first [`VISIBLE_PROJECT_BADGES`] projects it is in, drawn as an overlapping
    /// stack before the chevron.
    pub visible_projects: Vec<ProjectBadge>,
    /// How many more projects it is in than `visible_projects` shows: the "+N" chip, 0 for none.
    pub more_projects: u32,
    /// The name of every project it is in, for the tooltip on the stack.
    pub project_names: Vec<String>,
}

/// How many project badges a row draws before a "+N" chip stands for the rest.
pub const VISIBLE_PROJECT_BADGES: usize = 3;

/// "github.com" from `https://github.com/o/n`, `git@github.com:o/n.git` or `ssh://git@host/o/n`.
fn host_of(remote_url: &str) -> Option<&str> {
    let rest = remote_url.split_once("://").map_or(remote_url, |(_, r)| r);
    let authority = rest.split(['/', ':']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

/// "host · default branch · N projects", leaving out what is unknown.
fn meta_of(repository: &Repository, projects: usize) -> String {
    let mut parts = vec![
        repository
            .remote_url
            .as_deref()
            .and_then(host_of)
            .unwrap_or("Local")
            .to_owned(),
    ];
    parts.extend(repository.default_branch.clone());
    if projects > 0 {
        parts.push(count_of(projects as u32, "project", "projects"));
    }
    parts.join(" · ")
}

/// The repositories list, ready to draw. Open one with `Intent::OpenRepository`.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoriesView {
    /// By name; archived ones only while `show_archived`.
    pub rows: Vec<RepositoryRowView>,
    pub show_archived: bool,
    /// How many archived repositories the toggle would show.
    pub archived_count: u32,
    /// Why the list is empty: "Loading repositories…", "Every repository is archived" or "No
    /// repositories yet" (then `empty_actions` says what to do).
    pub empty_message: Option<String>,
    /// The Add menu: Add folder, Clone repository and New project, in order.
    pub add_actions: Vec<AddActionView>,
    /// The same three actions, drawn in place of the empty list; empty while the list is loading,
    /// has rows, or only archived ones.
    pub empty_actions: Vec<AddActionView>,
    /// The flow that is open over the list (`Intent::AddRepository`), if one is.
    pub add: Option<AddRepositoryView>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// The list's own state: just the toggle.
#[derive(Debug, Default)]
pub struct RepositoriesScreen {
    show_archived: bool,
}

impl RepositoriesScreen {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, event: ListEvent) -> Vec<Effect> {
        match event {
            ListEvent::SetShowArchived(show) => self.show_archived = show,
        }
        Vec::new()
    }

    /// `online`: the Add menu works only with the daemon. The open flow (`add`) is the app's to
    /// fill in.
    pub(crate) fn view(&self, catalog: &Catalog, online: bool) -> RepositoriesView {
        let archived_count = catalog
            .repositories()
            .iter()
            .filter(|r| r.archived_at.is_some())
            .count();
        let rows: Vec<RepositoryRowView> = catalog
            .repositories()
            .iter()
            .filter(|r| self.show_archived || r.archived_at.is_none())
            .map(|r| {
                let projects = catalog.projects_of(r.id);
                RepositoryRowView {
                    id: r.id.to_string(),
                    name: r.name.clone(),
                    remote_url: r.remote_url.clone(),
                    default_branch: r.default_branch.clone(),
                    archived: r.archived_at.is_some(),
                    meta: meta_of(r, projects.len()),
                    visible_projects: projects
                        .iter()
                        .take(VISIBLE_PROJECT_BADGES)
                        .map(|p| badge_of(p))
                        .collect(),
                    more_projects: projects.len().saturating_sub(VISIBLE_PROJECT_BADGES) as u32,
                    project_names: projects.iter().map(|p| p.name.clone()).collect(),
                }
            })
            .collect();
        let mut empty_actions = Vec::new();
        let empty_message = rows.is_empty().then(|| {
            if catalog.is_stale() && catalog.repositories().is_empty() {
                "Loading repositories…".to_owned()
            } else if archived_count > 0 && !self.show_archived {
                "Every repository is archived".to_owned()
            } else {
                empty_actions = add_actions(online);
                "No repositories yet".to_owned()
            }
        });
        RepositoriesView {
            rows,
            show_archived: self.show_archived,
            archived_count: archived_count as u32,
            empty_message,
            add_actions: add_actions(online),
            empty_actions,
            add: None,
            stale: !online,
            banner_tone: if catalog.error().is_some() {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: catalog.error().map(str::to_owned),
        }
    }
}

/// What can happen to a repository's detail.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    CheckoutsLoaded {
        repository_id: RepositoryId,
        checkouts: Vec<Checkout>,
    },
    LoadFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    RenameTapped {
        name: String,
    },
    ArchiveTapped,
    UnarchiveTapped,
    DeleteTapped,
    /// A write was refused or failed.
    WriteFailed {
        failure: ClientFailure,
    },
    /// A write went through (the app has already put the answer in the catalog).
    Written,
}

/// One checkout, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckoutRowView {
    pub id: String,
    pub name: String,
    pub path: String,
    /// "Primary", "Clone" or "Worktree".
    pub kind_label: String,
    pub branch: Option<String>,
    /// A run that has not settled works in it.
    pub busy: bool,
}

/// A repository's detail, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoryDetailView {
    pub repository_id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    pub checkouts: Vec<CheckoutRowView>,
    /// A run is working in at least one checkout.
    pub busy: bool,
    /// e.g. "A run is working in 1 of 3 checkouts"; `None` when idle.
    pub busy_label: Option<String>,
    /// The projects it is linked to.
    pub projects: Vec<ProjectRefView>,
    pub can_rename: bool,
    pub rename_disabled_reason: Option<String>,
    pub can_archive: bool,
    pub archive_disabled_reason: Option<String>,
    pub can_unarchive: bool,
    pub unarchive_disabled_reason: Option<String>,
    /// Only a repository with no history can be deleted.
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    /// A write is on its way.
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// The MCP servers effective for this repository, each with its override control (OT plan
    /// c95247a4). The app fills it in from Settings' MCP model; send `Intent::Mcp` with
    /// `McpInput::SetRepository` to change one. Not drawn until `loaded`.
    pub mcp: McpRepositoryView,
    /// The repository's project actions, to edit (plan 69db36ec). The app fills it in; send
    /// `Intent::Actions` to change them.
    pub actions: ActionsSettingsView,
    /// Publishing to a forge: only for a repository with no remote (and not archived).
    pub publish: Option<PublishView>,
}

#[derive(Debug)]
pub struct RepositoryDetailScreen {
    repository_id: RepositoryId,
    publish: Publish,
    checkouts: Option<Vec<Checkout>>,
    loading: bool,
    /// The write in flight.
    writing: Option<RepositoryWrite>,
    online: bool,
    error: Option<String>,
}

impl RepositoryDetailScreen {
    #[must_use]
    pub fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            publish: Publish::new(repository_id),
            checkouts: None,
            loading: false,
            writing: None,
            online: false,
            error: None,
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        self.publish.set_online(online);
        if !online {
            self.loading = false;
            self.writing = None;
        }
    }

    /// The user did something in the Publish form. `repository` is this screen's catalog entry.
    pub(crate) fn publish_input(
        &mut self,
        input: PublishInput,
        repository: Option<&Repository>,
    ) -> Vec<Effect> {
        self.publish.input(input, repository)
    }

    /// Something came back for the Publish form.
    pub(crate) fn publish_event(&mut self, event: publish::Event) -> Vec<Effect> {
        self.publish.update(event)
    }

    /// The repository a finished publish made, once.
    pub(crate) fn take_published(&mut self) -> Option<ot_client::domain::PublishedRepository> {
        self.publish.take_published()
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadCheckouts {
            repository_id: self.repository_id,
        }]
    }

    fn write(&mut self, repository: Option<&Repository>, write: RepositoryWrite) -> Vec<Effect> {
        let blocked = match &write {
            RepositoryWrite::Rename(name) => self.rename_block(repository, Some(name)),
            RepositoryWrite::Archive => self.archive_block(repository),
            RepositoryWrite::Unarchive => self.unarchive_block(repository),
            RepositoryWrite::Delete => self.delete_block(repository),
        };
        if blocked.is_some() {
            return Vec::new();
        }
        let write = match write {
            RepositoryWrite::Rename(name) => RepositoryWrite::Rename(name.trim().to_owned()),
            other => other,
        };
        self.writing = Some(write.clone());
        vec![Effect::WriteRepository {
            repository_id: self.repository_id,
            write,
        }]
    }

    /// `repository` is this screen's entry in the catalog.
    pub(crate) fn update(&mut self, event: Event, repository: Option<&Repository>) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => self.load(),
            Event::CheckoutsLoaded {
                repository_id,
                checkouts,
            } if repository_id == self.repository_id => {
                self.loading = false;
                self.error = None;
                self.checkouts = Some(checkouts);
                Vec::new()
            }
            Event::LoadFailed {
                repository_id,
                failure,
            } if repository_id == self.repository_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::RenameTapped { name } => self.write(repository, RepositoryWrite::Rename(name)),
            Event::ArchiveTapped => self.write(repository, RepositoryWrite::Archive),
            Event::UnarchiveTapped => self.write(repository, RepositoryWrite::Unarchive),
            Event::DeleteTapped => self.write(repository, RepositoryWrite::Delete),
            Event::WriteFailed { failure } => {
                let Some(write) = self.writing.take() else {
                    return Vec::new();
                };
                let (title, retry) = match write {
                    RepositoryWrite::Rename(name) => (
                        "Could not rename the repository",
                        Some(Intent::RenameRepository { name }),
                    ),
                    RepositoryWrite::Archive => (
                        "Could not archive the repository",
                        Some(Intent::ArchiveRepository),
                    ),
                    RepositoryWrite::Unarchive => (
                        "Could not restore the repository",
                        Some(Intent::UnarchiveRepository),
                    ),
                    RepositoryWrite::Delete => ("Could not delete the repository", None),
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::Repository(self.repository_id),
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
            Event::Written => {
                self.writing = None;
                // Archiving or renaming changes what the checkouts' list says too.
                self.load()
            }
            Event::CheckoutsLoaded { .. } | Event::LoadFailed { .. } => Vec::new(),
        }
    }

    fn write_block(&self, repository: Option<&Repository>) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if repository.is_none() {
            Some("The repository has not loaded".to_owned())
        } else if self.writing.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    /// `name` is the new name; `None` asks only whether renaming is possible at all.
    fn rename_block(&self, repository: Option<&Repository>, name: Option<&str>) -> Option<String> {
        self.write_block(repository).or_else(|| {
            let name = name?.trim();
            if name.is_empty() {
                Some("A repository needs a name".to_owned())
            } else if repository.is_some_and(|r| r.name == name) {
                Some("That is already its name".to_owned())
            } else {
                None
            }
        })
    }

    fn archive_block(&self, repository: Option<&Repository>) -> Option<String> {
        self.write_block(repository).or_else(|| {
            repository
                .is_some_and(|r| r.archived_at.is_some())
                .then(|| "Already archived".to_owned())
        })
    }

    fn unarchive_block(&self, repository: Option<&Repository>) -> Option<String> {
        self.write_block(repository).or_else(|| {
            repository
                .is_some_and(|r| r.archived_at.is_none())
                .then(|| "Not archived".to_owned())
        })
    }

    fn delete_block(&self, repository: Option<&Repository>) -> Option<String> {
        self.write_block(repository)
            .or_else(|| match &self.checkouts {
                None => Some("Loading its checkouts…".to_owned()),
                Some(checkouts) if !checkouts.is_empty() => Some(format!(
                    "It has history ({}). Archive it instead.",
                    count_of(checkouts.len() as u32, "checkout", "checkouts")
                )),
                Some(_) => None,
            })
    }

    pub(crate) fn view(&self, catalog: &Catalog) -> RepositoryDetailView {
        let repository = catalog.repository(self.repository_id);
        let mut ordered: Vec<&Checkout> = self.checkouts.iter().flatten().collect();
        ordered.sort_by_key(|c| (checkout_kind_rank(c.kind), c.path.as_str()));
        let checkouts: Vec<CheckoutRowView> = ordered
            .into_iter()
            .map(|c| CheckoutRowView {
                id: c.id.to_string(),
                name: c.display_name.clone(),
                path: c.path.clone(),
                kind_label: checkout_kind_label(c.kind).to_owned(),
                branch: c.branch.clone(),
                busy: c.busy,
            })
            .collect();
        let busy_count = checkouts.iter().filter(|c| c.busy).count();
        let (rename, archive, unarchive, delete) = (
            self.rename_block(repository, None),
            self.archive_block(repository),
            self.unarchive_block(repository),
            self.delete_block(repository),
        );
        let not_found = repository.is_none() && !catalog.is_stale();
        RepositoryDetailView {
            repository_id: self.repository_id.to_string(),
            name: repository.map_or_else(
                || {
                    if not_found {
                        "Repository".to_owned()
                    } else {
                        "Loading…".to_owned()
                    }
                },
                |r| r.name.clone(),
            ),
            remote_url: repository.and_then(|r| r.remote_url.clone()),
            default_branch: repository.and_then(|r| r.default_branch.clone()),
            archived: repository.is_some_and(|r| r.archived_at.is_some()),
            busy: busy_count > 0,
            busy_label: (busy_count > 0).then(|| {
                format!(
                    "A run is working in {busy_count} of {}",
                    count_of(checkouts.len() as u32, "checkout", "checkouts")
                )
            }),
            checkouts,
            projects: catalog
                .projects_of(self.repository_id)
                .into_iter()
                .map(ProjectRefView::of)
                .collect(),
            can_rename: rename.is_none(),
            rename_disabled_reason: rename,
            can_archive: archive.is_none(),
            archive_disabled_reason: archive,
            can_unarchive: unarchive.is_none(),
            unarchive_disabled_reason: unarchive,
            can_delete: delete.is_none(),
            delete_disabled_reason: delete,
            working: self.writing.is_some(),
            loading: self.loading,
            stale: !self.online,
            banner_tone: if self.error.is_some() || not_found {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: if not_found {
                Some("That repository no longer exists".to_owned())
            } else {
                self.error.clone()
            },
            mcp: McpRepositoryView::default(),
            actions: actions::settings::view(None, self.repository_id, &[], false, false),
            publish: self.publish.view(repository),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{CheckoutId, CheckoutKind, UnixMillis, project_palette};

    use super::*;

    fn repo(name: &str) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: Some(format!("https://github.com/o/{name}")),
            default_branch: Some("main".to_owned()),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn checkout(repository_id: RepositoryId, busy: bool) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id,
            kind: CheckoutKind::Primary,
            path: "/code/x".to_owned(),
            branch: Some("main".to_owned()),
            display_name: "x".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy,
            missing_since: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    fn catalog(repositories: Vec<Repository>) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories,
        });
        catalog
    }

    fn catalog_with_projects(repository: Repository, projects: usize) -> Catalog {
        let summaries = (0..projects)
            .map(|n| {
                let id = ot_client::domain::ProjectId::new_v7();
                ot_client::ProjectSummary {
                    project: ot_client::domain::Project {
                        id,
                        name: format!("Project {n}"),
                        description: None,
                        abbreviation: None,
                        color: project_palette()[0].clone(),
                        avatar_version: None,
                        created_at: UnixMillis(1),
                        updated_at: UnixMillis(1),
                    },
                    repository_ids: vec![repository.id],
                    plan_count: 0,
                }
            })
            .collect();
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: summaries,
            repositories: vec![repository],
        });
        catalog
    }

    fn row_with(projects: usize) -> RepositoryRowView {
        let catalog = catalog_with_projects(repo("apex"), projects);
        let mut view = RepositoriesScreen::new().view(&catalog, true);
        view.rows.remove(0)
    }

    #[test]
    fn a_row_caps_its_badges_at_three_and_counts_the_rest() {
        for (projects, visible, more, meta) in [
            (0, 0, 0, "github.com · main"),
            (1, 1, 0, "github.com · main · 1 project"),
            (3, 3, 0, "github.com · main · 3 projects"),
            (4, 3, 1, "github.com · main · 4 projects"),
            (10, 3, 7, "github.com · main · 10 projects"),
        ] {
            let row = row_with(projects);
            assert_eq!(row.visible_projects.len(), visible, "{projects} projects");
            assert_eq!(row.more_projects, more, "{projects} projects");
            assert_eq!(row.project_names.len(), projects, "{projects} projects");
            assert_eq!(row.meta, meta, "{projects} projects");
        }
        assert_eq!(
            row_with(4).project_names.last().map(String::as_str),
            Some("Project 3")
        );
    }

    #[test]
    fn the_meta_line_names_the_host_whatever_the_remote_looks_like() {
        for (remote, host) in [
            (Some("https://github.com/o/n"), "github.com"),
            (Some("git@github.com:o/n.git"), "github.com"),
            (
                Some("ssh://git@git.example.com:2222/o/n"),
                "git.example.com",
            ),
            (Some("https://www.gitlab.com/o/n"), "gitlab.com"),
            (None, "Local"),
        ] {
            let mut r = repo("n");
            r.remote_url = remote.map(str::to_owned);
            assert_eq!(meta_of(&r, 0), format!("{host} · main"), "{remote:?}");
        }
        let mut r = repo("n");
        r.default_branch = None;
        assert_eq!(meta_of(&r, 2), "github.com · 2 projects");
    }

    #[test]
    fn archived_repositories_hide_behind_the_toggle() {
        let mut archived = repo("old");
        archived.archived_at = Some(UnixMillis(5));
        let catalog = catalog(vec![repo("apex"), archived]);
        let mut screen = RepositoriesScreen::new();
        let view = screen.view(&catalog, true);
        assert_eq!(
            view.rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["apex"]
        );
        assert_eq!((view.show_archived, view.archived_count), (false, 1));
        screen.update(ListEvent::SetShowArchived(true));
        let view = screen.view(&catalog, true);
        assert_eq!(view.rows.len(), 2);
        assert!(view.rows.iter().any(|r| r.name == "old" && r.archived));
    }

    #[test]
    fn a_second_clone_is_labelled_and_listed_after_the_primary() {
        let r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let at = |path: &str, kind: CheckoutKind| Checkout {
            path: path.to_owned(),
            display_name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            kind,
            ..checkout(r.id, false)
        };
        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: vec![
                    at("/code/a-worktree", CheckoutKind::Worktree),
                    at("/code/b-scratch", CheckoutKind::Clone),
                    at("/code/c-apex", CheckoutKind::Primary),
                ],
            },
            Some(&r),
        );
        let view = screen.view(&catalog(vec![r.clone()]));
        let rows: Vec<_> = view
            .checkouts
            .iter()
            .map(|c| (c.name.as_str(), c.kind_label.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("c-apex", "Primary"),
                ("b-scratch", "Clone"),
                ("a-worktree", "Worktree"),
            ]
        );
    }

    #[test]
    fn delete_waits_for_the_checkouts_and_is_refused_while_there_is_history() {
        let r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let catalog = catalog(vec![r.clone()]);
        assert_eq!(
            screen.update(Event::Opened, Some(&r)),
            [Effect::LoadCheckouts {
                repository_id: r.id
            }]
        );
        let view = screen.view(&catalog);
        assert!(!view.can_delete);
        assert_eq!(
            view.delete_disabled_reason.as_deref(),
            Some("Loading its checkouts…")
        );

        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: vec![checkout(r.id, true), checkout(r.id, false)],
            },
            Some(&r),
        );
        let view = screen.view(&catalog);
        assert!(!view.can_delete && view.can_archive && view.can_rename);
        assert_eq!(
            view.delete_disabled_reason.as_deref(),
            Some("It has history (2 checkouts). Archive it instead.")
        );
        assert_eq!(
            view.busy_label.as_deref(),
            Some("A run is working in 1 of 2 checkouts")
        );
        assert_eq!(screen.update(Event::DeleteTapped, Some(&r)), []);

        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: Vec::new(),
            },
            Some(&r),
        );
        assert!(screen.view(&catalog).can_delete);
        assert_eq!(
            screen.update(Event::DeleteTapped, Some(&r)),
            [Effect::WriteRepository {
                repository_id: r.id,
                write: RepositoryWrite::Delete
            }]
        );
        assert!(screen.view(&catalog).working);
    }

    #[test]
    fn renaming_needs_a_new_non_empty_name_and_archiving_toggles() {
        let mut r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::RenameTapped { name: "  ".into() }, Some(&r)),
            []
        );
        assert_eq!(
            screen.update(
                Event::RenameTapped {
                    name: "apex".into()
                },
                Some(&r)
            ),
            []
        );
        assert_eq!(
            screen.update(
                Event::RenameTapped {
                    name: " rocket ".into()
                },
                Some(&r)
            ),
            [Effect::WriteRepository {
                repository_id: r.id,
                write: RepositoryWrite::Rename("rocket".to_owned())
            }]
        );
        let effects = screen.update(
            Event::WriteFailed {
                failure: ClientFailure::new(crate::client::FailureKind::Conflict, "nope"),
            },
            Some(&r),
        );
        assert_eq!(screen.view(&catalog(vec![r.clone()])).banner, None);
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not rename the repository", "nope").with_retry(
                    "Retry",
                    Intent::RenameRepository {
                        name: "rocket".to_owned()
                    },
                    RetryTarget::Repository(screen.repository_id())
                )
            )]
        );

        assert_eq!(screen.update(Event::UnarchiveTapped, Some(&r)), []);
        assert_eq!(screen.update(Event::ArchiveTapped, Some(&r)).len(), 1);
        screen.update(Event::Written, Some(&r));
        r.archived_at = Some(UnixMillis(9));
        assert_eq!(screen.update(Event::ArchiveTapped, Some(&r)), []);
        assert_eq!(screen.update(Event::UnarchiveTapped, Some(&r)).len(), 1);
    }

    #[test]
    fn writes_are_disabled_offline() {
        let r = repo("apex");
        let screen = RepositoryDetailScreen::new(r.id);
        let view = screen.view(&catalog(vec![r]));
        assert!(!view.can_rename && !view.can_archive);
        assert_eq!(
            view.archive_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert!(view.stale);
    }
}
