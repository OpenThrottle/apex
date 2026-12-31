//! The Repositories list's model: four tabs with counts, a text filter, a group and a sort
//! choice, and per-row labels, so neither UI derives anything. It mirrors the Projects list
//! (`crate::projects`), so the two screens feel the same.
//!
//! The list holds only what the user picked ([`RepositoriesList`]); the rows are built from the
//! catalog each time, so they follow it. [`ordered_ids`] is the order the rows are drawn in,
//! which the repository page steps along.

use ot_client::RepositoryActivity;
use ot_client::domain::Repository;

use crate::add_repository::{AddAction, add_actions};
use crate::automations::relative_time;
use crate::badge::{ProjectBadge, badge_of};
use crate::catalog::Catalog;
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::remote::{host_of, open_work_of, owner_of};
use crate::repositories::RepositoriesView;

/// How many project badges a row draws before a "+N" chip stands for the rest.
pub const VISIBLE_PROJECT_BADGES: usize = 3;

/// One of the list's four tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RepositoriesTab {
    /// Every repository that is not archived.
    #[default]
    All,
    /// Not archived, and linked to at least one project.
    InAProject,
    /// Not archived, and linked to no project.
    NoProject,
    /// Archived ones only.
    Archived,
}

impl RepositoriesTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 4] = [Self::All, Self::InAProject, Self::NoProject, Self::Archived];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::InAProject => "In a project",
            Self::NoProject => "No project",
            Self::Archived => "Archived",
        }
    }

    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::All | Self::Archived => Tone::Neutral,
            Self::InAProject => Tone::Active,
            Self::NoProject => Tone::Warning,
        }
    }

    fn matches(self, entry: &Entry<'_>) -> bool {
        let archived = entry.repository.archived_at.is_some();
        match self {
            Self::All => !archived,
            Self::InAProject => !archived && entry.project_count > 0,
            Self::NoProject => !archived && entry.project_count == 0,
            Self::Archived => archived,
        }
    }
}

/// How the list is grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RepositoriesGroupBy {
    /// One group per owner of the remote; "Local" for a repository with none.
    #[default]
    Owner,
    None,
}

impl RepositoriesGroupBy {
    pub const ALL: [Self; 2] = [Self::Owner, Self::None];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Owner => "Owner",
            Self::None => "No grouping",
        }
    }
}

/// How the rows are ordered (within a group, when grouped).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RepositoriesSort {
    #[default]
    Name,
    Updated,
}

impl RepositoriesSort {
    pub const ALL: [Self; 2] = [Self::Name, Self::Updated];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Updated => "Last updated",
        }
    }
}

/// What the user can do on the Repositories list. A UI sends these through
/// `Intent::Repositories`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositoriesInput {
    SetTab {
        tab: RepositoriesTab,
    },
    /// The filter box's text; blank matches every repository.
    SetFilter {
        text: String,
    },
    SetGroupBy {
        group_by: RepositoriesGroupBy,
    },
    SetSort {
        sort: RepositoriesSort,
    },
    /// "Add to a project": link the repository to the project picked from
    /// [`RepositoriesView::project_choices`].
    AddToProject {
        repository_id: String,
        project_id: String,
    },
}

/// What the user picked on the list. Kept by the app across screens, so the repository page
/// steps along the same order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepositoriesList {
    tab: RepositoriesTab,
    filter: String,
    group_by: RepositoriesGroupBy,
    sort: RepositoriesSort,
}

impl RepositoriesList {
    /// Apply a choice. `AddToProject` is a write, which the app handles.
    pub(crate) fn update(&mut self, input: RepositoriesInput) {
        match input {
            RepositoriesInput::SetTab { tab } => self.tab = tab,
            RepositoriesInput::SetFilter { text } => self.filter = text,
            RepositoriesInput::SetGroupBy { group_by } => self.group_by = group_by,
            RepositoriesInput::SetSort { sort } => self.sort = sort,
            RepositoriesInput::AddToProject { .. } => {}
        }
    }
}

/// One tab, with how many repositories it holds (ignoring the filter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoriesTabView {
    /// What `SetTab` takes.
    pub tab: RepositoriesTab,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
    pub selected: bool,
}

/// One entry of the Group menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoriesGroupChoiceView {
    pub group_by: RepositoriesGroupBy,
    pub label: String,
    pub selected: bool,
}

/// One entry of the Sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoriesSortChoiceView {
    pub sort: RepositoriesSort,
    pub label: String,
    pub selected: bool,
}

/// One entry of the key strip under the list or the page: `J K`, "move".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryKeyHintView {
    pub keys: String,
    pub label: String,
}

impl RepositoryKeyHintView {
    pub(super) fn new(keys: &str, label: &str) -> Self {
        Self {
            keys: keys.to_owned(),
            label: label.to_owned(),
        }
    }
}

/// A repository's plans that are open: "2 running · 1 blocked".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryOpenWorkView {
    pub label: String,
    /// Warning when a plan is blocked, active when one runs, neutral otherwise.
    pub tone: Tone,
}

/// The short row the phone draws: owner and name, the open work and the checkouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryCompactRowView {
    /// `None` for a repository with no remote.
    pub owner: Option<String>,
    pub name: String,
    pub open_work: Option<RepositoryOpenWorkView>,
    pub checkouts_label: Option<String>,
}

/// The "Add to a project" action of a repository that is in none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryAddToProjectView {
    /// "Add to a project".
    pub label: String,
    pub enabled: bool,
    /// Why not: offline, or no project to add it to.
    pub disabled_reason: Option<String>,
}

/// A project a repository can be added to.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoryProjectChoiceView {
    /// What `AddToProject` takes.
    pub project_id: String,
    pub name: String,
    pub badge: ProjectBadge,
}

/// One repository row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoryRowView {
    pub id: String,
    /// The repository's name, apart from its owner.
    pub name: String,
    /// The owner of the remote; `None` for a repository with no remote.
    pub owner: Option<String>,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    /// The one muted line under the name: "github.com · main · 10 projects". The host is "Local" when
    /// there is no remote, and the project count is left out when it is in none.
    pub meta: String,
    /// The open-work column; `None` when nothing is open.
    pub open_work: Option<RepositoryOpenWorkView>,
    /// "3 checkouts", "3 checkouts · 1 missing"; `None` until the activity has loaded.
    pub checkouts_label: Option<String>,
    pub checkout_count: u32,
    pub missing_checkout_count: u32,
    /// The badges of the first [`VISIBLE_PROJECT_BADGES`] projects it is in, drawn as an overlapping
    /// stack before the chevron.
    pub visible_projects: Vec<ProjectBadge>,
    /// How many more projects it is in than `visible_projects` shows: the "+N" chip, 0 for none.
    pub more_projects: u32,
    /// The name of every project it is in, for the tooltip on the stack.
    pub project_names: Vec<String>,
    /// The repository is in no project.
    pub in_no_project: bool,
    /// "Add to a project", for a repository that is in none and not archived.
    pub add_to_project: Option<RepositoryAddToProjectView>,
    /// When a plan in the repository last changed: "3 h ago"; `None` before any activity.
    pub updated_label: Option<String>,
    pub updated_at_ms: Option<i64>,
    /// The phone's row.
    pub compact: RepositoryCompactRowView,
}

/// A run of rows under one header.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoryGroupView {
    /// "openthrottle", "Local", "Repositories".
    pub label: String,
    /// The header is drawn; false when the list is not grouped.
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    pub rows: Vec<RepositoryRowView>,
}

/// Which optional columns have anything to show, so a UI draws no empty column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryColumnsView {
    pub open_work: bool,
    pub default_branch: bool,
    pub checkouts: bool,
    pub projects: bool,
    pub updated: bool,
}

/// Where a repository sits when grouped.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GroupKey {
    Owner(String),
    Local,
}

pub(super) struct Entry<'a> {
    repository: &'a Repository,
    activity: Option<&'a RepositoryActivity>,
    project_count: usize,
    projects: Vec<&'a ot_client::domain::Project>,
}

impl Entry<'_> {
    fn owner(&self) -> Option<String> {
        self.repository.remote_url.as_deref().and_then(owner_of)
    }

    fn group(&self) -> GroupKey {
        self.owner()
            .map_or(GroupKey::Local, |o| GroupKey::Owner(o.to_lowercase()))
    }

    fn matches(&self, filter: &str) -> bool {
        let needle = filter.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        let owner = self.owner();
        [
            Some(self.repository.name.as_str()),
            owner.as_deref(),
            self.repository.default_branch.as_deref(),
        ]
        .into_iter()
        .flatten()
        .chain(self.projects.iter().map(|p| p.name.as_str()))
        .any(|text| text.to_lowercase().contains(&needle))
    }

    fn updated_key(&self) -> i64 {
        self.activity
            .and_then(|a| a.plans.last_activity_at)
            .unwrap_or(self.repository.updated_at)
            .0
    }

    fn row(&self, now: i64, add_block: Option<&str>) -> RepositoryRowView {
        let r = self.repository;
        let owner = self.owner();
        let open_work = self
            .activity
            .and_then(|a| open_work_of(&a.plans))
            .map(|(label, tone)| RepositoryOpenWorkView { label, tone });
        let checkouts_label = self.activity.map(checkouts_label_of);
        let updated_at_ms = self
            .activity
            .and_then(|a| a.plans.last_activity_at)
            .map(|at| at.0);
        let in_no_project = self.project_count == 0;
        RepositoryRowView {
            id: r.id.to_string(),
            name: r.name.clone(),
            owner: owner.clone(),
            remote_url: r.remote_url.clone(),
            default_branch: r.default_branch.clone(),
            archived: r.archived_at.is_some(),
            meta: meta_of(r, self.project_count),
            open_work: open_work.clone(),
            checkouts_label: checkouts_label.clone(),
            checkout_count: self.activity.map_or(0, |a| a.checkout_count),
            missing_checkout_count: self.activity.map_or(0, |a| a.missing_checkout_count),
            visible_projects: self
                .projects
                .iter()
                .take(VISIBLE_PROJECT_BADGES)
                .map(|p| badge_of(p))
                .collect(),
            more_projects: self.project_count.saturating_sub(VISIBLE_PROJECT_BADGES) as u32,
            project_names: self.projects.iter().map(|p| p.name.clone()).collect(),
            in_no_project,
            add_to_project: (in_no_project && r.archived_at.is_none()).then(|| {
                RepositoryAddToProjectView {
                    label: "Add to a project".to_owned(),
                    enabled: add_block.is_none(),
                    disabled_reason: add_block.map(str::to_owned),
                }
            }),
            updated_label: updated_at_ms.map(|at| relative_time(now, at)),
            updated_at_ms,
            compact: RepositoryCompactRowView {
                owner,
                name: r.name.clone(),
                open_work,
                checkouts_label,
            },
        }
    }
}

/// "3 checkouts", "3 checkouts · 1 missing"; "No checkouts" with none.
fn checkouts_label_of(activity: &RepositoryActivity) -> String {
    if activity.checkout_count == 0 {
        return "No checkouts".to_owned();
    }
    let mut label = count_of(activity.checkout_count, "checkout", "checkouts");
    if activity.missing_checkout_count > 0 {
        label.push_str(&format!(
            " \u{b7} {} missing",
            activity.missing_checkout_count
        ));
    }
    label
}

/// "host · default branch · N projects", leaving out what is unknown.
pub(super) fn meta_of(repository: &Repository, projects: usize) -> String {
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
    parts.join(" \u{b7} ")
}

fn entries(catalog: &Catalog) -> Vec<Entry<'_>> {
    catalog
        .repositories()
        .iter()
        .map(|repository| {
            let projects = catalog.projects_of(repository.id);
            Entry {
                repository,
                activity: catalog.repository_activity(repository.id),
                project_count: projects.len(),
                projects,
            }
        })
        .collect()
}

/// The groups the list draws, with the choices applied.
fn groups(
    catalog: &Catalog,
    list: &RepositoriesList,
    now: i64,
    add_block: Option<&str>,
) -> Vec<RepositoryGroupView> {
    let mut shown: Vec<Entry<'_>> = entries(catalog)
        .into_iter()
        .filter(|e| list.tab.matches(e) && e.matches(&list.filter))
        .collect();
    match list.sort {
        RepositoriesSort::Name => {
            shown.sort_by_key(|e| e.repository.name.to_lowercase());
        }
        RepositoriesSort::Updated => shown.sort_by(|a, b| {
            b.updated_key().cmp(&a.updated_key()).then_with(|| {
                a.repository
                    .name
                    .to_lowercase()
                    .cmp(&b.repository.name.to_lowercase())
            })
        }),
    }
    if shown.is_empty() {
        return Vec::new();
    }
    if list.group_by == RepositoriesGroupBy::None {
        let rows: Vec<RepositoryRowView> = shown.iter().map(|e| e.row(now, add_block)).collect();
        return vec![RepositoryGroupView {
            label: "Repositories".to_owned(),
            show_header: false,
            tone: Tone::Neutral,
            count: rows.len() as u32,
            rows,
        }];
    }
    let mut keys: Vec<GroupKey> = shown.iter().map(Entry::group).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .map(|key| {
            let members: Vec<&Entry<'_>> = shown.iter().filter(|e| e.group() == key).collect();
            let rows: Vec<RepositoryRowView> =
                members.iter().map(|e| e.row(now, add_block)).collect();
            RepositoryGroupView {
                label: members
                    .first()
                    .and_then(|e| e.owner())
                    .unwrap_or_else(|| "Local".to_owned()),
                show_header: true,
                tone: Tone::Neutral,
                count: rows.len() as u32,
                rows,
            }
        })
        .collect()
}

/// The ids of the repositories the list shows, in the order it draws them: what the repository
/// page's previous and next step along.
pub(crate) fn ordered_ids(catalog: &Catalog, list: &RepositoriesList) -> Vec<String> {
    groups(catalog, list, 0, None)
        .into_iter()
        .flat_map(|g| g.rows)
        .map(|r| r.id)
        .collect()
}

/// The repositories list's view.
pub(crate) fn list_view(
    catalog: &Catalog,
    list: &RepositoriesList,
    online: bool,
    now: i64,
) -> RepositoriesView {
    let project_choices: Vec<RepositoryProjectChoiceView> = catalog
        .projects()
        .iter()
        .map(|p| RepositoryProjectChoiceView {
            project_id: p.project.id.to_string(),
            name: p.project.name.clone(),
            badge: badge_of(&p.project),
        })
        .collect();
    let add_block = if !online {
        Some(OFFLINE_REASON)
    } else if project_choices.is_empty() {
        Some("Create a project first")
    } else {
        None
    };
    let groups = groups(catalog, list, now, add_block);
    let rows: Vec<RepositoryRowView> = groups.iter().flat_map(|g| g.rows.clone()).collect();
    let all = entries(catalog);
    let count_of_tab = |tab: RepositoriesTab| all.iter().filter(|e| tab.matches(e)).count() as u32;
    let tabs: Vec<RepositoriesTabView> = RepositoriesTab::ALL
        .into_iter()
        .map(|tab| RepositoriesTabView {
            tab,
            label: tab.label().to_owned(),
            count: count_of_tab(tab),
            tone: tab.tone(),
            selected: tab == list.tab,
        })
        .collect();
    let mut empty_actions = Vec::new();
    let empty_message = rows.is_empty().then(|| {
        if catalog.repositories().is_empty() {
            if catalog.is_stale() {
                "Loading repositories\u{2026}".to_owned()
            } else {
                empty_actions = add_actions(online);
                "No repositories yet".to_owned()
            }
        } else if !list.filter.trim().is_empty() {
            format!(
                "No repositories match \u{201c}{}\u{201d}.",
                list.filter.trim()
            )
        } else {
            match list.tab {
                RepositoriesTab::All => "Every repository is archived".to_owned(),
                RepositoriesTab::InAProject => "No repository is in a project.".to_owned(),
                RepositoriesTab::NoProject => "Every repository is in a project.".to_owned(),
                RepositoriesTab::Archived => "No archived repositories.".to_owned(),
            }
        }
    });
    let actions = add_actions(online);
    // The split button: Clone is the main action, the rest sit behind its chevron.
    let (mut primary, mut secondary) = (None, Vec::new());
    for action in actions.iter().cloned() {
        if action.action == AddAction::Clone {
            primary = Some(action);
        } else {
            secondary.push(action);
        }
    }
    let add_primary = primary.unwrap_or_else(|| secondary.remove(0));
    RepositoriesView {
        columns: RepositoryColumnsView {
            open_work: rows.iter().any(|r| r.open_work.is_some()),
            default_branch: rows.iter().any(|r| r.default_branch.is_some()),
            checkouts: rows.iter().any(|r| r.checkouts_label.is_some()),
            projects: rows.iter().any(|r| !r.project_names.is_empty()),
            updated: rows.iter().any(|r| r.updated_label.is_some()),
        },
        rows,
        groups,
        tabs,
        tab: list.tab,
        filter: list.filter.clone(),
        group_by: list.group_by,
        sort: list.sort,
        group_choices: RepositoriesGroupBy::ALL
            .into_iter()
            .map(|g| RepositoriesGroupChoiceView {
                group_by: g,
                label: g.label().to_owned(),
                selected: g == list.group_by,
            })
            .collect(),
        sort_choices: RepositoriesSort::ALL
            .into_iter()
            .map(|s| RepositoriesSortChoiceView {
                sort: s,
                label: s.label().to_owned(),
                selected: s == list.sort,
            })
            .collect(),
        key_hints: vec![
            RepositoryKeyHintView::new("J K", "move"),
            RepositoryKeyHintView::new("\u{21b5}", "open"),
            RepositoryKeyHintView::new("N", "add"),
            RepositoryKeyHintView::new("/", "filter"),
        ],
        project_choices,
        empty_message,
        add_actions: actions,
        add_primary,
        add_secondary: secondary,
        empty_actions,
        add: None,
        stale: !online,
        banner_tone: if catalog.error().is_some() {
            Tone::Danger
        } else {
            Tone::Neutral
        },
        banner: catalog.error().map(str::to_owned),
        filter_label: "Filter repositories".to_owned(),
        filter_placeholder: "Filter by owner, name or project".to_owned(),
        group_label: "Group".to_owned(),
        sort_label: "Sort".to_owned(),
        tabs_label: "Repositories".to_owned(),
        archived_label: "Archived".to_owned(),
        more_add_label: "More ways to add a repository".to_owned(),
        open_label: "Open".to_owned(),
    }
}
