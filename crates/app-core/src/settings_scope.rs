//! The scope bar of the scoped Settings pages (Worktrees, Source control, Issues, Permissions,
//! Threads, Agents; OT plan 01a2bf4f): All repositories, one project or one repository, whose settings those are and
//! who else has their own ("The defaults · 1 project and 2 repositories have their own"), and
//! where a value the scope does not set comes from ("From project Apex").
//!
//! The settings screen keeps one chosen scope for all of these pages: each page shows it as it opens.

use std::collections::BTreeSet;

use ot_client::SettingsOverrides;
use ot_client::domain::{ProjectId, RepositoryId, SettingKey, SettingSource, SettingsScope};

use crate::actions::shared::FILE as PROJECT_FILE;
use crate::catalog::Catalog;
use crate::worktree_settings::{WorktreeScopeGroupView, WorktreeScopeOptionView};

/// "Settings for", before the scope picker.
pub(crate) const SCOPE_LABEL: &str = "Settings for";
/// The scope bar's reset button.
pub(crate) const RESET_TO_DEFAULTS: &str = "Reset to defaults";

/// A Settings page with per-project and per-repository overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopedPage {
    Worktrees,
    SourceControl,
    Issues,
    Permissions,
    Threads,
    Agents,
}

impl ScopedPage {
    /// Whether `key` is set on this page. The other settings of the Worktrees page are not
    /// `SettingKey`s.
    pub(crate) fn has_key(self, key: SettingKey) -> bool {
        let page = match key {
            SettingKey::ForgeGithubEnabled
            | SettingKey::ForgeGitlabEnabled
            | SettingKey::ForgeBitbucketEnabled
            | SettingKey::ForgeForgejoEnabled
            | SettingKey::ForgeAzureDevOpsEnabled
            | SettingKey::ForgeHostMappings
            | SettingKey::ForgeKind
            | SettingKey::SourceControlRemote
            | SettingKey::SourceControlDraft
            | SettingKey::SourceControlBaseBranch
            | SettingKey::SourceControlAutoPull => Some(Self::SourceControl),
            SettingKey::IssuesTracker
            | SettingKey::IssuesLinearTeam
            | SettingKey::IssuesJiraSite
            | SettingKey::IssuesJiraProject => Some(Self::Issues),
            SettingKey::ChatDefaultAccess => Some(Self::Permissions),
            SettingKey::ChatDefaultAgent
            | SettingKey::ChatAutoResume
            | SettingKey::ChatContinueAfterRestart => Some(Self::Threads),
            SettingKey::AgentsEnabled => Some(Self::Agents),
            // Global only: no repository can have its own.
            SettingKey::RepositoriesLocation
            | SettingKey::BrowserLocation
            | SettingKey::BrowserAllowedSites
            | SettingKey::BrowserPageZoom
            | SettingKey::BrowserPageColorScheme
            | SettingKey::BrowserNewWindowTarget
            | SettingKey::BrowserSearchEngine
            | SettingKey::BrowserOpenedLinkTarget
            | SettingKey::BrowserAgentTabsFloat
            | SettingKey::BrowserRecordingFrameRate
            | SettingKey::BrowserRecordingShowInput
            | SettingKey::DevicesAgentsAllowed
            | SettingKey::AttachmentsLocation
            | SettingKey::TerminalShell
            | SettingKey::TerminalShellArgs
            | SettingKey::TerminalOpenPagesIn
            | SettingKey::LoopsMaxConcurrent
            | SettingKey::AutomationsMaxConcurrent
            | SettingKey::UpdatesTrack
            | SettingKey::UpdatesCheckAutomatically
            | SettingKey::AppWelcomeDone
            | SettingKey::HostNoticeThresholds
            | SettingKey::AgentsNiceness
            | SettingKey::LogsRetentionDays
            | SettingKey::CapturesRetentionDays
            | SettingKey::DiagnosticsOtlpTracesUrl
            | SettingKey::PowerProfile
            | SettingKey::FeedbackAgents
            | SettingKey::EnvironmentName => None,
            SettingKey::ChatDefaultThreadMode => Some(Self::Worktrees),
            // Edited in the repository's own Hosts card.
            SettingKey::ProjectHostWeights => None,
        };
        page == Some(self)
    }

    /// The projects and repositories that store something of their own on this page.
    pub(crate) fn overriding(self, overrides: &SettingsOverrides) -> Overriding {
        let here = |keys: &[SettingKey], worktrees: bool| {
            (self == Self::Worktrees && worktrees) || keys.iter().any(|&key| self.has_key(key))
        };
        Overriding {
            projects: overrides
                .projects
                .iter()
                .filter(|o| here(&o.keys, o.worktrees))
                .map(|o| o.project_id)
                .collect(),
            repositories: overrides
                .repositories
                .iter()
                .filter(|o| here(&o.keys, o.worktrees))
                .map(|o| o.repository_id)
                .collect(),
        }
    }
}

/// Who has settings of their own on one page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Overriding {
    projects: BTreeSet<ProjectId>,
    repositories: BTreeSet<RepositoryId>,
}

/// The scope bar, ready for a page's view.
pub(crate) struct ScopeBar {
    pub groups: Vec<WorktreeScopeGroupView>,
    pub selected_label: String,
    pub project_id: Option<String>,
    pub repository_id: Option<String>,
    pub status: String,
    pub reset_note: String,
}

impl ScopeBar {
    /// `own` is whether the shown scope stores something on the page; `overriding` is everyone
    /// that does, none until the list has arrived.
    pub(crate) fn new(
        catalog: &Catalog,
        scope: SettingsScope,
        own: bool,
        overriding: Option<&Overriding>,
    ) -> Self {
        let (groups, selected_label) = scope_groups(catalog, scope);
        // What a repository falls back to: its project, when that has settings on this page.
        let project = match scope {
            SettingsScope::Repository(id) => catalog
                .project_followed_by(id)
                .filter(|p| overriding.is_some_and(|o| o.projects.contains(&p.id))),
            SettingsScope::Global | SettingsScope::Project(_) => None,
        };
        let fallback = project.map_or_else(
            || "All repositories".to_owned(),
            |p| format!("project {}", p.name),
        );
        Self {
            groups,
            selected_label,
            project_id: match scope {
                SettingsScope::Project(id) => Some(id.to_string()),
                _ => None,
            },
            repository_id: match scope {
                SettingsScope::Repository(id) => Some(id.to_string()),
                _ => None,
            },
            status: scope_status(scope, own, &fallback, overriding),
            reset_note: if scope == SettingsScope::Global {
                String::new()
            } else {
                format!("Resetting goes back to {fallback}")
            },
        }
    }
}

/// The picker's key for a scope, which [`parse_scope`] reads back.
pub(crate) fn scope_key(scope: SettingsScope) -> String {
    match scope {
        SettingsScope::Global => "all".to_owned(),
        SettingsScope::Project(id) => format!("project:{id}"),
        SettingsScope::Repository(id) => format!("repository:{id}"),
    }
}

pub(crate) fn parse_scope(key: &str) -> Option<SettingsScope> {
    match key.split_once(':') {
        None => (key == "all").then_some(SettingsScope::Global),
        Some(("project", id)) => id.parse().ok().map(SettingsScope::Project),
        Some(("repository", id)) => id.parse().ok().map(SettingsScope::Repository),
        Some(_) => None,
    }
}

/// Whether the catalog has the scope's project or repository.
pub(crate) fn is_known(catalog: &Catalog, scope: SettingsScope) -> bool {
    match scope {
        SettingsScope::Global => true,
        SettingsScope::Project(id) => catalog.project(id).is_some(),
        SettingsScope::Repository(id) => catalog.repository(id).is_some(),
    }
}

/// The scope's project or repository was deleted: a loaded catalog does not have it.
pub(crate) fn is_gone(catalog: &Catalog, scope: SettingsScope) -> bool {
    !catalog.is_stale() && !is_known(catalog, scope)
}

/// All repositories, then the projects, then the repositories (each beside the project it
/// follows), and the shown scope's name. Archived projects and repositories are hidden, except the
/// one on show.
fn scope_groups(catalog: &Catalog, shown: SettingsScope) -> (Vec<WorktreeScopeGroupView>, String) {
    let option = |scope: SettingsScope, label: &str| WorktreeScopeOptionView {
        key: scope_key(scope),
        repository_id: match scope {
            SettingsScope::Repository(id) => Some(id.to_string()),
            _ => None,
        },
        label: label.to_owned(),
        detail: None,
        selected: scope == shown,
    };
    let projects: Vec<_> = catalog
        .projects_and(match shown {
            SettingsScope::Project(id) => Some(id),
            _ => None,
        })
        .iter()
        .map(|p| option(SettingsScope::Project(p.project.id), &p.project.name))
        .collect();
    let repositories: Vec<_> = catalog
        .repositories()
        .iter()
        .filter(|r| r.archived_at.is_none() || SettingsScope::Repository(r.id) == shown)
        .map(|r| WorktreeScopeOptionView {
            detail: catalog.project_followed_by(r.id).map(|p| p.name.clone()),
            ..option(SettingsScope::Repository(r.id), &r.name)
        })
        .collect();
    let groups: Vec<_> = [
        (
            None,
            vec![option(SettingsScope::Global, "All repositories")],
        ),
        (Some("Projects".to_owned()), projects),
        (Some("Repositories".to_owned()), repositories),
    ]
    .into_iter()
    .filter(|(_, options)| !options.is_empty())
    .map(|(heading, options)| WorktreeScopeGroupView { heading, options })
    .collect();
    let selected = groups
        .iter()
        .flat_map(|group| &group.options)
        .find(|option| option.selected)
        .map_or_else(|| "All repositories".to_owned(), |o| o.label.clone());
    (groups, selected)
}

/// Where a value the shown scope does not set comes from, by the layer it came from. Nothing at
/// All repositories, whose unset values are all the defaults.
pub(crate) fn inherited_label(
    catalog: &Catalog,
    scope: SettingsScope,
    source: SettingSource,
) -> String {
    match (source, scope) {
        (_, SettingsScope::Global) => String::new(),
        (SettingSource::Default, _) => "Default".to_owned(),
        (SettingSource::ProjectFile, _) => format!("From {PROJECT_FILE}"),
        _ => format!("From {}", layer_name(catalog, scope, source)),
    }
}

/// The layer above the shown scope that a value comes from: "project Apex", or "All
/// repositories", which is also where a value no layer sets would be set.
pub(crate) fn layer_name(catalog: &Catalog, scope: SettingsScope, source: SettingSource) -> String {
    match (source, scope) {
        (SettingSource::Project, SettingsScope::Repository(id)) => {
            catalog.project_followed_by(id).map_or_else(
                || "its project".to_owned(),
                |project| format!("project {}", project.name),
            )
        }
        _ => "All repositories".to_owned(),
    }
}

/// What a row says of a value the shown scope sets itself.
pub(crate) const fn own_label(scope: SettingsScope) -> &'static str {
    match scope {
        SettingsScope::Global => "Changed from the default",
        SettingsScope::Project(_) => "Set for this project",
        SettingsScope::Repository(_) => "Set for this repository",
    }
}

/// The choice on a row that clears what the shown scope sets.
pub(crate) const fn reset_label(scope: SettingsScope) -> &'static str {
    match scope {
        SettingsScope::Global => "Reset to default",
        SettingsScope::Project(_) | SettingsScope::Repository(_) => "Inherit",
    }
}

/// The scope bar's status line: whose values show, and how many have their own.
fn scope_status(
    scope: SettingsScope,
    own: bool,
    fallback: &str,
    overriding: Option<&Overriding>,
) -> String {
    let what = match scope {
        SettingsScope::Global => "The defaults".to_owned(),
        _ if own => "Its own settings".to_owned(),
        SettingsScope::Project(_) | SettingsScope::Repository(_) => format!("Same as {fallback}"),
    };
    let Some(overriding) = overriding else {
        return what;
    };
    let mut overriding = overriding.clone();
    // The shown scope's own state is known before the refreshed list arrives.
    match scope {
        SettingsScope::Global => {}
        SettingsScope::Project(id) if own => {
            overriding.projects.insert(id);
        }
        SettingsScope::Project(id) => {
            overriding.projects.remove(&id);
        }
        SettingsScope::Repository(id) if own => {
            overriding.repositories.insert(id);
        }
        SettingsScope::Repository(id) => {
            overriding.repositories.remove(&id);
        }
    }
    let (projects, repositories) = (overriding.projects.len(), overriding.repositories.len());
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let who: Vec<String> = [
        count(projects, "project", "projects"),
        count(repositories, "repository", "repositories"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let have = match projects + repositories {
        0 => return format!("{what} · No project or repository has its own"),
        1 => "has its own",
        _ => "have their own",
    };
    format!("{what} · {} {have}", who.join(" and "))
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{Project, Repository, UnixMillis};
    use ot_client::{PlanActivity, ProjectOverrides, ProjectSummary, RepositoryOverrides};

    use super::*;

    const GLOBAL: SettingsScope = SettingsScope::Global;

    fn repository(name: &str) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn project(name: &str, repositories: &[&Repository]) -> ProjectSummary {
        ProjectSummary {
            project: Project {
                id: ProjectId::new_v7(),
                name: name.to_owned(),
                description: None,
                abbreviation: None,
                color: ot_client::domain::project_color_for(name),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: repositories.iter().map(|r| r.id).collect(),
            plan_count: 0,
            activity: PlanActivity::default(),
        }
    }

    /// `shared` is in projects Zebra and apex, `loose` in none.
    fn catalog() -> (Catalog, ProjectId, RepositoryId, RepositoryId) {
        let (shared, loose) = (repository("shared"), repository("loose"));
        let (zebra, apex) = (project("Zebra", &[&shared]), project("apex", &[&shared]));
        let ids = (apex.project.id, shared.id, loose.id);
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: vec![zebra, apex],
            repositories: vec![loose, shared],
        });
        (catalog, ids.0, ids.1, ids.2)
    }

    #[test]
    fn each_page_counts_only_its_own_overrides() {
        let ids: Vec<_> = (0..4).map(|_| RepositoryId::new_v7()).collect();
        let project_id = ProjectId::new_v7();
        let of = |n: usize, keys: Vec<SettingKey>, worktrees| RepositoryOverrides {
            repository_id: ids[n],
            keys,
            worktrees,
        };
        let list = SettingsOverrides {
            projects: vec![ProjectOverrides {
                project_id,
                keys: vec![SettingKey::ChatDefaultAccess],
                worktrees: true,
            }],
            repositories: vec![
                of(0, vec![SettingKey::SourceControlDraft], false),
                of(1, vec![SettingKey::IssuesTracker], true),
                of(2, Vec::new(), true),
                of(3, vec![SettingKey::ChatDefaultThreadMode], false),
            ],
        };
        let of = |page: ScopedPage| {
            let found = page.overriding(&list);
            (found.projects.len(), found.repositories)
        };
        assert_eq!(of(ScopedPage::SourceControl), (0, [ids[0]].into()));
        assert_eq!(of(ScopedPage::Issues), (0, [ids[1]].into()));
        assert_eq!(
            of(ScopedPage::Worktrees),
            (1, [ids[1], ids[2], ids[3]].into())
        );
        assert_eq!(of(ScopedPage::Permissions), (1, BTreeSet::new()));
    }

    #[test]
    fn the_picker_lists_all_then_projects_then_repositories_and_its_keys_read_back() {
        let (catalog, apex, shared, _) = catalog();
        let scope = SettingsScope::Project(apex);
        let (groups, selected) = scope_groups(&catalog, scope);
        let drawn: Vec<_> = groups
            .iter()
            .map(|g| {
                let labels: Vec<_> = g
                    .options
                    .iter()
                    .map(|o| (o.label.as_str(), o.detail.as_deref()))
                    .collect();
                (g.heading.as_deref(), labels)
            })
            .collect();
        assert_eq!(
            drawn,
            [
                (None, vec![("All repositories", None)]),
                (Some("Projects"), vec![("apex", None), ("Zebra", None)]),
                (
                    Some("Repositories"),
                    vec![("loose", None), ("shared", Some("apex"))]
                ),
            ]
        );
        assert_eq!(selected, "apex");
        for scope in [GLOBAL, scope, SettingsScope::Repository(shared)] {
            assert_eq!(parse_scope(&scope_key(scope)), Some(scope));
        }
        for junk in ["", "project", "project:nope", "team:1"] {
            assert_eq!(parse_scope(junk), None, "{junk}");
        }
    }

    #[test]
    fn the_status_counts_projects_and_repositories_and_follows_the_shown_scope() {
        let (catalog, apex, shared, loose) = catalog();
        let status = |scope, own, overriding: Option<&Overriding>| {
            ScopeBar::new(&catalog, scope, own, overriding).status
        };
        let both = Overriding {
            projects: [apex].into(),
            repositories: [shared, loose].into(),
        };
        let none = Overriding::default();
        assert_eq!(
            status(GLOBAL, false, Some(&both)),
            "The defaults · 1 project and 2 repositories have their own"
        );
        assert_eq!(
            status(GLOBAL, false, Some(&none)),
            "The defaults · No project or repository has its own"
        );
        assert_eq!(status(GLOBAL, false, None), "The defaults");
        // One that has just saved or reset counts so before the list catches up.
        assert_eq!(
            status(SettingsScope::Project(apex), true, Some(&none)),
            "Its own settings · 1 project has its own"
        );
        assert_eq!(
            status(SettingsScope::Project(apex), false, Some(&both)),
            "Same as All repositories · 2 repositories have their own"
        );
        assert_eq!(
            status(SettingsScope::Repository(shared), false, Some(&both)),
            "Same as project apex · 1 project and 1 repository have their own"
        );
    }

    #[test]
    fn a_reset_and_an_inherited_value_name_what_they_fall_back_to() {
        let (catalog, apex, shared, loose) = catalog();
        let own = Overriding {
            projects: [apex].into(),
            ..Overriding::default()
        };
        let note = |scope, overriding: &Overriding| {
            ScopeBar::new(&catalog, scope, true, Some(overriding)).reset_note
        };
        let (project, shared) = (
            SettingsScope::Project(apex),
            SettingsScope::Repository(shared),
        );
        assert_eq!(note(GLOBAL, &own), "");
        assert_eq!(
            note(project, &own),
            "Resetting goes back to All repositories"
        );
        assert_eq!(note(shared, &own), "Resetting goes back to project apex");
        assert_eq!(
            note(shared, &Overriding::default()),
            "Resetting goes back to All repositories"
        );

        let label = |scope, source| inherited_label(&catalog, scope, source);
        // The first project by name, ignoring case.
        assert_eq!(label(shared, SettingSource::Project), "From project apex");
        assert_eq!(
            label(project, SettingSource::Global),
            "From All repositories"
        );
        assert_eq!(
            label(SettingsScope::Repository(loose), SettingSource::Default),
            "Default"
        );
        assert_eq!(label(GLOBAL, SettingSource::Default), "");
    }
}
