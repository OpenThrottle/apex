//! The project picker's rows (plan on the plans UX round): "All projects" first, a Pinned group, a
//! Recent group, then the projects under their repository's owner, each with its repository beside the name so
//! two near-duplicates ("OpenThrottle Apex" and "OpenThrottle/apex") can be told apart. This
//! builds the [`PopoverItem`]s the searchable popover draws; the projects come from the catalog
//! and the recents from `CommanderPrefs::recent_projects`.

use ot_client::domain::Repository;

use crate::catalog::Catalog;
use crate::popover_list::PopoverItem;

/// The id of the "All projects" row.
pub const ALL_PROJECTS_ID: &str = "";

/// The trigger's text while the list shows only plans with no project.
pub const NO_PROJECT_LABEL: &str = "No project";

/// The picker's footer entry that selects the no-project filter.
pub const NO_PROJECT_FOOTER: &str = "Plans with no project";

/// The group of projects whose repository has no owner (or that have no repository).
pub const OTHER_GROUP: &str = "Other";

/// The group of the pinned projects, before every other (plan 01a2bf4f).
pub const PINNED_GROUP: &str = "Pinned";

/// The group of the last-used projects.
pub const RECENT_GROUP: &str = "Recent";

/// One project the picker can choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectChoice {
    pub id: String,
    pub name: String,
    /// The owner (organisation or user) of the project's first repository's remote.
    pub owner: Option<String>,
    /// That repository as `owner/name` (the remote's path), else its name; `+N` when the
    /// project has more.
    pub repository: Option<String>,
    /// Position among the recently used projects (0 is the latest); `None` when not recent.
    pub recent: Option<u32>,
    /// Pinned projects come first, in a group of their own.
    pub pinned: bool,
}

/// The owner and `owner/name` of a normalized remote (`https://host/owner/name`), when it has an
/// owner. A `file://` remote has none.
fn remote_parts(remote: &str) -> Option<(String, String)> {
    let rest = remote.strip_prefix("https://")?;
    let (_, path) = rest.split_once('/')?;
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let owner = segments.next()?;
    let name = path.rsplit('/').find(|s| !s.is_empty())?;
    (name != owner).then(|| (owner.to_owned(), format!("{owner}/{name}")))
}

fn describe(repositories: &[&Repository]) -> (Option<String>, Option<String>) {
    let active: Vec<&Repository> = repositories
        .iter()
        .copied()
        .filter(|r| r.archived_at.is_none())
        .collect();
    let Some(first) = active.first() else {
        return (None, None);
    };
    let parts = first.remote_url.as_deref().and_then(remote_parts);
    let (owner, label) = match parts {
        Some((owner, label)) => (Some(owner), label),
        None => (None, first.name.clone()),
    };
    let label = match active.len() {
        1 => label,
        n => format!("{label} +{}", n - 1),
    };
    (owner, Some(label))
}

/// The picker's choices from the catalog, marking `recent` (project ids, latest first).
#[must_use]
pub fn project_choices(catalog: &Catalog, recent: &[String]) -> Vec<ProjectChoice> {
    catalog
        .projects()
        .iter()
        .map(|summary| {
            let id = summary.project.id.to_string();
            let (owner, repository) = describe(&catalog.project_repositories(summary.project.id));
            let recent = recent
                .iter()
                .position(|r| *r == id)
                .and_then(|at| u32::try_from(at).ok());
            ProjectChoice {
                id,
                name: summary.project.name.clone(),
                owner,
                repository,
                recent,
                pinned: summary.project.pinned_at.is_some(),
            }
        })
        .collect()
}

/// The popover's items: "All projects", Pinned (by name), Recent (latest first, those not pinned),
/// then every project under its owner (owners by name, "Other" last, the pinned ones first within
/// one).
#[must_use]
pub fn project_items(choices: &[ProjectChoice]) -> Vec<PopoverItem> {
    let item = |choice: &ProjectChoice, group: &str| {
        PopoverItem::new(choice.id.clone(), choice.name.clone())
            .detail(choice.repository.clone())
            .group(group)
    };
    let mut items = vec![PopoverItem::new(ALL_PROJECTS_ID, "All projects")];
    items.extend(
        choices
            .iter()
            .filter(|c| c.pinned)
            .map(|c| item(c, PINNED_GROUP)),
    );
    let mut recent: Vec<&ProjectChoice> = choices
        .iter()
        .filter(|c| c.recent.is_some() && !c.pinned)
        .collect();
    recent.sort_by_key(|c| c.recent);
    items.extend(recent.into_iter().map(|c| item(c, RECENT_GROUP)));
    let mut owners: Vec<&str> = choices.iter().filter_map(|c| c.owner.as_deref()).collect();
    owners.sort_by_key(|o| o.to_lowercase());
    owners.dedup();
    for owner in owners {
        items.extend(
            choices
                .iter()
                .filter(|c| c.owner.as_deref() == Some(owner))
                .map(|c| item(c, owner)),
        );
    }
    items.extend(
        choices
            .iter()
            .filter(|c| c.owner.is_none())
            .map(|c| item(c, OTHER_GROUP)),
    );
    items
}

#[cfg(test)]
mod tests {
    use ot_client::ProjectSummary;
    use ot_client::domain::{Project, ProjectId, RepositoryId, UnixMillis};

    use super::*;
    use crate::catalog::Event;
    use crate::popover_list::PopoverList;

    fn repo(name: &str, remote: Option<&str>, archived: bool) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: archived.then_some(UnixMillis(2)),
        }
    }

    fn summary(name: &str, repositories: &[&Repository]) -> ProjectSummary {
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
            activity: ot_client::PlanActivity::default(),
        }
    }

    fn catalog() -> (Catalog, Vec<String>) {
        let apex = repo("apex", Some("https://github.com/OpenThrottle/apex"), false);
        let site = repo("site", Some("https://github.com/acme/site"), false);
        let local = repo("scratch", None, false);
        let old = repo("old", Some("https://github.com/acme/old"), true);
        let projects = vec![
            summary("OpenThrottle Apex", &[&apex]),
            summary("Site", &[&site, &old]),
            summary("Scratch", &[&local]),
            summary("Empty", &[]),
        ];
        let ids = projects.iter().map(|p| p.project.id.to_string()).collect();
        let mut catalog = Catalog::default();
        catalog.update(Event::Loaded {
            projects,
            repositories: vec![apex, site, local, old],
        });
        (catalog, ids)
    }

    #[test]
    fn owner_and_repository_come_from_the_remote_and_archived_ones_are_ignored() {
        let (catalog, _) = catalog();
        let choices = project_choices(&catalog, &[]);
        let by = |name: &str| choices.iter().find(|c| c.name == name).expect("project");
        let apex = by("OpenThrottle Apex");
        assert_eq!(apex.owner.as_deref(), Some("OpenThrottle"));
        assert_eq!(apex.repository.as_deref(), Some("OpenThrottle/apex"));
        let site = by("Site");
        assert_eq!(site.owner.as_deref(), Some("acme"));
        assert_eq!(site.repository.as_deref(), Some("acme/site"));
        let scratch = by("Scratch");
        assert_eq!(scratch.owner, None);
        assert_eq!(scratch.repository.as_deref(), Some("scratch"));
        assert_eq!(
            (by("Empty").owner.clone(), by("Empty").repository.clone()),
            (None, None)
        );
    }

    #[test]
    fn a_project_with_several_repositories_says_how_many_more() {
        let a = repo("a", Some("https://github.com/o/a"), false);
        let b = repo("b", Some("https://github.com/o/b"), false);
        assert_eq!(
            describe(&[&a, &b]),
            (Some("o".to_owned()), Some("o/a +1".to_owned()))
        );
        assert_eq!(remote_parts("file:///srv/git/r"), None);
        assert_eq!(remote_parts("https://github.com/solo"), None);
    }

    #[test]
    fn items_are_all_projects_then_recent_then_owners_and_other() {
        let (catalog, ids) = catalog();
        let recent = vec![ids[1].clone(), ids[0].clone()];
        let items = project_items(&project_choices(&catalog, &recent));
        let shape: Vec<(Option<&str>, &str)> = items
            .iter()
            .map(|i| (i.group.as_deref(), i.title.as_str()))
            .collect();
        assert_eq!(
            shape,
            [
                (None, "All projects"),
                (Some("Recent"), "Site"),
                (Some("Recent"), "OpenThrottle Apex"),
                (Some("acme"), "Site"),
                (Some("OpenThrottle"), "OpenThrottle Apex"),
                (Some("Other"), "Empty"),
                (Some("Other"), "Scratch"),
            ]
        );
        assert_eq!(items[0].id, ALL_PROJECTS_ID);
        assert_eq!(
            items[1].id, items[3].id,
            "a recent project repeats under its owner"
        );
        assert_eq!(items[2].detail.as_deref(), Some("OpenThrottle/apex"));
    }

    #[test]
    fn a_pinned_project_leads_and_an_archived_one_is_left_out() {
        let (mut catalog, ids) = catalog();
        for (name, pin) in [("Site", true), ("Scratch", false)] {
            let mut summary = catalog
                .all_projects()
                .iter()
                .find(|p| p.project.name == name)
                .expect("project")
                .clone();
            if pin {
                summary.project.pinned_at = Some(UnixMillis(3));
            } else {
                summary.project.archived_at = Some(UnixMillis(3));
            }
            catalog.put_project(summary);
        }
        let recent = vec![ids[1].clone(), ids[2].clone(), ids[0].clone()];
        let items = project_items(&project_choices(&catalog, &recent));
        let shape: Vec<(Option<&str>, &str)> = items
            .iter()
            .map(|i| (i.group.as_deref(), i.title.as_str()))
            .collect();
        assert_eq!(
            shape,
            [
                (None, "All projects"),
                (Some("Pinned"), "Site"),
                (Some("Recent"), "OpenThrottle Apex"),
                (Some("acme"), "Site"),
                (Some("OpenThrottle"), "OpenThrottle Apex"),
                (Some("Other"), "Empty"),
            ]
        );
        // A lookup by id still finds the archived one, so its plans keep its name.
        assert!(catalog.project(ids[2].parse().expect("id")).is_some());
    }

    #[test]
    fn typing_filters_by_name_and_by_repository() {
        let (catalog, _) = catalog();
        let items = project_items(&project_choices(&catalog, &[]));
        let mut list = PopoverList::new();
        let titles = |list: &PopoverList| -> Vec<String> {
            list.view(&items, None)
                .groups
                .into_iter()
                .flat_map(|g| g.rows)
                .map(|r| r.title)
                .collect()
        };
        list.set_query("scratch");
        assert_eq!(titles(&list), ["Scratch"]);
        list.set_query("acme/site");
        assert_eq!(titles(&list), ["Site"]);
        list.set_query("zzzz");
        assert!(titles(&list).is_empty());
    }
}
