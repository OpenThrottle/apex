//! The Projects list's model: four tabs with counts, a text filter, a group and a sort choice,
//! and per-row labels, so neither UI derives anything (OT plan 47fc0e58).
//!
//! The list holds only what the user picked ([`ProjectsList`]); the rows are built from the
//! catalog each time, so they follow it. [`ordered_ids`] is the order the rows are drawn in,
//! which the project page steps along.

use ot_client::ProjectSummary;
use ot_client::domain::Repository;

use crate::automations::relative_time;
use crate::badge::{ProjectBadge, badge_of};
use crate::catalog::Catalog;
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::remote::owner_of;

/// One of the list's four tabs. Archived projects are only in [`Self::Archived`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProjectsTab {
    #[default]
    All,
    /// Projects with a plan that is pending, queued, running or blocked.
    WithOpenPlans,
    /// Projects with no linked repository.
    NeedsSetup,
    /// Archived ones only: a project's page brings it back.
    Archived,
}

impl ProjectsTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 4] = [
        Self::All,
        Self::WithOpenPlans,
        Self::NeedsSetup,
        Self::Archived,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::WithOpenPlans => "With open plans",
            Self::NeedsSetup => "Needs setup",
            Self::Archived => "Archived",
        }
    }

    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::All | Self::Archived => Tone::Neutral,
            Self::WithOpenPlans => Tone::Active,
            Self::NeedsSetup => Tone::Warning,
        }
    }

    pub(crate) fn matches(self, summary: &ProjectSummary) -> bool {
        let archived = summary.project.archived_at.is_some();
        match self {
            Self::All => !archived,
            Self::WithOpenPlans => !archived && summary.activity.open > 0,
            Self::NeedsSetup => !archived && summary.repository_ids.is_empty(),
            Self::Archived => archived,
        }
    }
}

/// The keys that pin or unpin the highlighted project, in the list or in a picker.
pub(crate) const PIN_PROJECT_KEYS: &str = "\u{21e7}\u{2318}P";

/// "N need setup" for the sidebar's Projects row while any project has no repository: the
/// rule the Needs setup tab lists by. `None` when there are none.
#[must_use]
pub(crate) fn needs_setup_note(projects: &[&ProjectSummary]) -> Option<String> {
    let n = projects
        .iter()
        .filter(|p| ProjectsTab::NeedsSetup.matches(p))
        .count();
    (n > 0).then(|| format!("{n} need setup"))
}

/// How the list is grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProjectsGroupBy {
    /// "Needs setup" first, then one group per repository owner.
    #[default]
    Owner,
    None,
}

impl ProjectsGroupBy {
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
pub enum ProjectsSort {
    #[default]
    Name,
    Updated,
}

impl ProjectsSort {
    pub const ALL: [Self; 2] = [Self::Name, Self::Updated];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Updated => "Last updated",
        }
    }
}

/// What the user can do on the Projects list. A UI sends these through `Intent::Projects`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectsInput {
    SetTab {
        tab: ProjectsTab,
    },
    /// The filter box's text; blank matches every project.
    SetFilter {
        text: String,
    },
    SetGroupBy {
        group_by: ProjectsGroupBy,
    },
    SetSort {
        sort: ProjectsSort,
    },
}

/// What the user picked on the list. Kept by the app across screens, so the project page steps
/// along the same order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectsList {
    tab: ProjectsTab,
    filter: String,
    group_by: ProjectsGroupBy,
    sort: ProjectsSort,
}

impl ProjectsList {
    pub(crate) fn update(&mut self, input: ProjectsInput) {
        match input {
            ProjectsInput::SetTab { tab } => self.tab = tab,
            ProjectsInput::SetFilter { text } => self.filter = text,
            ProjectsInput::SetGroupBy { group_by } => self.group_by = group_by,
            ProjectsInput::SetSort { sort } => self.sort = sort,
        }
    }
}

/// One tab, with how many projects it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectsTabView {
    /// What `SetTab` takes.
    pub tab: ProjectsTab,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
    pub selected: bool,
}

/// One entry of the Group menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectsGroupChoiceView {
    pub group_by: ProjectsGroupBy,
    pub label: String,
    pub selected: bool,
}

/// One entry of the Sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectsSortChoiceView {
    pub sort: ProjectsSort,
    pub label: String,
    pub selected: bool,
}

/// One entry of the key strip under the list: `J K`, "move".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectKeyHintView {
    pub keys: String,
    pub label: String,
}

impl ProjectKeyHintView {
    pub(crate) fn new(keys: &str, label: &str) -> Self {
        Self {
            keys: keys.to_owned(),
            label: label.to_owned(),
        }
    }
}

/// A project's plans that are open: "2 running · 1 blocked".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectOpenWorkView {
    pub label: String,
    /// Warning when a plan is blocked, active when one runs, neutral otherwise.
    pub tone: Tone,
}

/// The short row the phone draws: the name, the open work and the plan count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCompactRowView {
    pub name: String,
    pub open_work: Option<ProjectOpenWorkView>,
    /// "3 plans".
    pub plans_label: String,
}

/// One project row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRowView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub description: Option<String>,
    /// e.g. "2 repositories"; "No repository" with none.
    pub repositories_label: String,
    /// e.g. "5 plans".
    pub plans_label: String,
    pub plan_count: u32,
    /// The project has no linked repository.
    pub needs_setup: bool,
    pub pinned: bool,
    /// "Archived", the pill on an archived row.
    pub archived_label: Option<String>,
    /// The open-work column; `None` when nothing is open.
    pub open_work: Option<ProjectOpenWorkView>,
    /// The first repository's name, "apex +2" when more are linked; `None` with none.
    pub repository_label: Option<String>,
    /// When a plan of the project last changed: "3 h ago"; `None` before any activity.
    pub updated_label: Option<String>,
    pub updated_at_ms: Option<i64>,
    /// The phone's row.
    pub compact: ProjectCompactRowView,
}

/// A run of rows under one header.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroupView {
    /// "Needs setup", "openthrottle", "Local", "Projects".
    pub label: String,
    /// The header is drawn; false when the list is not grouped.
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    /// A line after the count: why the group is there ("No repository linked, so a plan here
    /// has nowhere to run" for Needs setup).
    pub note: Option<String>,
    pub rows: Vec<ProjectRowView>,
}

/// Which optional columns have anything to show, so a UI draws no empty column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectColumnsView {
    pub open_work: bool,
    pub repository: bool,
    pub plans: bool,
    pub updated: bool,
}

/// The projects list, ready to draw. Open one with `Intent::OpenProject`; start a new one with
/// `Intent::OpenProjectEditor` and no id.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectsView {
    /// The shown rows, flat, in the order the groups draw them.
    pub rows: Vec<ProjectRowView>,
    pub groups: Vec<ProjectGroupView>,
    pub tabs: Vec<ProjectsTabView>,
    pub tab: ProjectsTab,
    /// The filter box's text.
    pub filter: String,
    pub group_by: ProjectsGroupBy,
    pub sort: ProjectsSort,
    pub group_choices: Vec<ProjectsGroupChoiceView>,
    pub sort_choices: Vec<ProjectsSortChoiceView>,
    pub columns: ProjectColumnsView,
    pub key_hints: Vec<ProjectKeyHintView>,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// The Add folder flow's sheet, while it is open over the list (the app fills it in).
    pub add: Option<crate::add_repository::AddRepositoryView>,
}

/// Where a project sits when grouped.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GroupKey {
    Pinned,
    Setup,
    Owner(String),
    Local,
}

struct Entry<'a> {
    summary: &'a ProjectSummary,
    repositories: Vec<&'a Repository>,
}

impl Entry<'_> {
    fn needs_setup(&self) -> bool {
        self.summary.repository_ids.is_empty()
    }

    /// Pinned, among the projects that are not archived.
    fn pinned(&self) -> bool {
        self.summary.project.pinned_at.is_some() && self.summary.project.archived_at.is_none()
    }

    fn group(&self) -> GroupKey {
        if self.pinned() {
            return GroupKey::Pinned;
        }
        if self.needs_setup() {
            return GroupKey::Setup;
        }
        self.repositories
            .first()
            .and_then(|r| r.remote_url.as_deref())
            .and_then(owner_of)
            .map_or(GroupKey::Local, |owner| {
                GroupKey::Owner(owner.to_lowercase())
            })
    }

    fn group_label(&self) -> String {
        match self.group() {
            GroupKey::Pinned => crate::project_picker::PINNED_GROUP.to_owned(),
            GroupKey::Setup => "Needs setup".to_owned(),
            GroupKey::Local => "Local".to_owned(),
            GroupKey::Owner(_) => self
                .repositories
                .first()
                .and_then(|r| r.remote_url.as_deref())
                .and_then(owner_of)
                .unwrap_or_default(),
        }
    }

    fn matches(&self, filter: &str) -> bool {
        let needle = filter.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        let p = &self.summary.project;
        let owner = self
            .repositories
            .first()
            .and_then(|r| r.remote_url.as_deref())
            .and_then(owner_of);
        [
            Some(p.name.as_str()),
            p.description.as_deref(),
            owner.as_deref(),
        ]
        .into_iter()
        .flatten()
        .chain(self.repositories.iter().map(|r| r.name.as_str()))
        .any(|text| text.to_lowercase().contains(&needle))
    }

    fn updated_key(&self) -> i64 {
        self.summary
            .activity
            .last_activity_at
            .unwrap_or(self.summary.project.updated_at)
            .0
    }

    fn row(&self, now: i64) -> ProjectRowView {
        let summary = self.summary;
        let n = summary.repository_ids.len();
        let open_work = open_work_of(summary);
        let name = summary.project.name.clone();
        let plans_label = count_of(summary.plan_count, "plan", "plans");
        let updated_at_ms = summary.activity.last_activity_at.map(|at| at.0);
        ProjectRowView {
            id: summary.project.id.to_string(),
            name: name.clone(),
            badge: badge_of(&summary.project),
            description: summary.project.description.clone(),
            repositories_label: if n == 0 {
                "No repository".to_owned()
            } else {
                count_of(n as u32, "repository", "repositories")
            },
            plans_label: plans_label.clone(),
            plan_count: summary.plan_count,
            needs_setup: self.needs_setup(),
            pinned: self.pinned(),
            archived_label: summary.project.archived_at.map(|_| "Archived".to_owned()),
            repository_label: self.repositories.first().map(|r| {
                if n > 1 {
                    format!("{} +{}", r.name, n - 1)
                } else {
                    r.name.clone()
                }
            }),
            updated_label: updated_at_ms.map(|at| relative_time(now, at)),
            updated_at_ms,
            compact: ProjectCompactRowView {
                name,
                open_work: open_work.clone(),
                plans_label,
            },
            open_work,
        }
    }
}

/// "2 running · 1 blocked · 3 up next"; `None` with nothing open.
fn open_work_of(summary: &ProjectSummary) -> Option<ProjectOpenWorkView> {
    crate::remote::open_work_of(&summary.activity)
        .map(|(label, tone)| ProjectOpenWorkView { label, tone })
}

fn entries<'a>(catalog: &'a Catalog) -> Vec<Entry<'a>> {
    catalog
        .all_projects()
        .iter()
        .map(|summary| Entry {
            summary,
            repositories: catalog.project_repositories(summary.project.id),
        })
        .collect()
}

/// The groups the list draws, with the choices applied.
fn groups(catalog: &Catalog, list: &ProjectsList, now: i64) -> Vec<ProjectGroupView> {
    let mut shown: Vec<Entry<'_>> = entries(catalog)
        .into_iter()
        .filter(|e| list.tab.matches(e.summary) && e.matches(&list.filter))
        .collect();
    match list.sort {
        // The catalog is already by name; a stable sort keeps it.
        ProjectsSort::Name => {
            shown.sort_by_key(|e| e.summary.project.name.to_lowercase());
        }
        ProjectsSort::Updated => shown.sort_by(|a, b| {
            b.updated_key().cmp(&a.updated_key()).then_with(|| {
                a.summary
                    .project
                    .name
                    .to_lowercase()
                    .cmp(&b.summary.project.name.to_lowercase())
            })
        }),
    }
    if shown.is_empty() {
        return Vec::new();
    }
    if list.group_by == ProjectsGroupBy::None {
        // The pinned ones still lead, and then both parts say what they are.
        let (pinned, rest): (Vec<&Entry<'_>>, Vec<&Entry<'_>>) =
            shown.iter().partition(|e| e.pinned());
        let show_header = !pinned.is_empty();
        return [
            (crate::project_picker::PINNED_GROUP, pinned),
            ("Projects", rest),
        ]
        .into_iter()
        .filter(|(_, members)| !members.is_empty())
        .map(|(label, members)| ProjectGroupView {
            label: label.to_owned(),
            show_header,
            tone: Tone::Neutral,
            count: members.len() as u32,
            note: None,
            rows: members.into_iter().map(|e| e.row(now)).collect(),
        })
        .collect();
    }
    let mut keys: Vec<GroupKey> = shown.iter().map(Entry::group).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .map(|key| {
            let members: Vec<&Entry<'_>> = shown.iter().filter(|e| e.group() == key).collect();
            let rows: Vec<ProjectRowView> = members.iter().map(|e| e.row(now)).collect();
            ProjectGroupView {
                label: members.first().map(|e| e.group_label()).unwrap_or_default(),
                show_header: true,
                tone: if key == GroupKey::Setup {
                    Tone::Warning
                } else {
                    Tone::Neutral
                },
                count: rows.len() as u32,
                note: (key == GroupKey::Setup)
                    .then(|| "No repository linked, so a plan here has nowhere to run".to_owned()),
                rows,
            }
        })
        .collect()
}

/// The ids of the projects the list shows, in the order it draws them: what the project page's
/// previous and next step along.
pub(crate) fn ordered_ids(catalog: &Catalog, list: &ProjectsList) -> Vec<String> {
    groups(catalog, list, 0)
        .into_iter()
        .flat_map(|g| g.rows)
        .map(|r| r.id)
        .collect()
}

/// The projects list's view.
pub(crate) fn list_view(
    catalog: &Catalog,
    list: &ProjectsList,
    online: bool,
    now: i64,
) -> ProjectsView {
    let groups = groups(catalog, list, now);
    let rows: Vec<ProjectRowView> = groups.iter().flat_map(|g| g.rows.clone()).collect();
    let tabs = ProjectsTab::ALL
        .into_iter()
        .map(|tab| ProjectsTabView {
            tab,
            label: tab.label().to_owned(),
            count: catalog
                .all_projects()
                .iter()
                .filter(|p| tab.matches(p))
                .count() as u32,
            tone: tab.tone(),
            selected: tab == list.tab,
        })
        .collect();
    let empty_message = rows.is_empty().then(|| {
        if catalog.all_projects().is_empty() {
            if catalog.is_stale() {
                "Loading projects\u{2026}".to_owned()
            } else {
                "No projects yet. Create one to group repositories and plans.".to_owned()
            }
        } else if !list.filter.trim().is_empty() {
            format!("No projects match \u{201c}{}\u{201d}.", list.filter.trim())
        } else if list.tab == ProjectsTab::NeedsSetup {
            "Every project has a repository.".to_owned()
        } else if list.tab == ProjectsTab::Archived {
            "No archived projects.".to_owned()
        } else if catalog.projects().is_empty() {
            "Every project is archived.".to_owned()
        } else {
            "No project has open plans.".to_owned()
        }
    });
    ProjectsView {
        columns: ProjectColumnsView {
            open_work: rows.iter().any(|r| r.open_work.is_some()),
            repository: rows.iter().any(|r| r.repository_label.is_some()),
            plans: !rows.is_empty(),
            updated: rows.iter().any(|r| r.updated_label.is_some()),
        },
        rows,
        groups,
        tabs,
        tab: list.tab,
        filter: list.filter.clone(),
        group_by: list.group_by,
        sort: list.sort,
        group_choices: ProjectsGroupBy::ALL
            .into_iter()
            .map(|g| ProjectsGroupChoiceView {
                group_by: g,
                label: g.label().to_owned(),
                selected: g == list.group_by,
            })
            .collect(),
        sort_choices: ProjectsSort::ALL
            .into_iter()
            .map(|s| ProjectsSortChoiceView {
                sort: s,
                label: s.label().to_owned(),
                selected: s == list.sort,
            })
            .collect(),
        key_hints: [
            ProjectKeyHintView::new("J K", "move"),
            ProjectKeyHintView::new("\u{21b5}", "open"),
            ProjectKeyHintView::new("N", "new project"),
            ProjectKeyHintView::new("/", "filter"),
        ]
        .into_iter()
        // An archived project is in no list a pin could move it up in.
        .chain(
            (list.tab != ProjectsTab::Archived)
                .then(|| ProjectKeyHintView::new(PIN_PROJECT_KEYS, "pin")),
        )
        .collect(),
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
        add: None,
    }
}

#[cfg(test)]
mod tests {
    use ot_client::PlanActivity;
    use ot_client::domain::{ProjectId, RepositoryId, UnixMillis};

    use super::*;

    fn repo(name: &str, url: Option<&str>) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: url.map(str::to_owned),
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn project(
        name: &str,
        repositories: &[&Repository],
        plans: u32,
        activity: PlanActivity,
    ) -> ProjectSummary {
        ProjectSummary {
            project: ot_client::domain::Project {
                id: ProjectId::new_v7(),
                name: name.to_owned(),
                description: None,
                abbreviation: None,
                color: ot_client::domain::project_color_for(name),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(5),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: repositories.iter().map(|r| r.id).collect(),
            plan_count: plans,
            activity,
        }
    }

    fn busy(open: u32, running: u32, blocked: u32, at: i64) -> PlanActivity {
        PlanActivity {
            open,
            running,
            blocked,
            last_activity_at: Some(UnixMillis(at)),
        }
    }

    /// apex and web on openthrottle, tool on acme, scratch with no remote, "Fresh" with nothing.
    fn fixture() -> Catalog {
        let apex = repo("apex", Some("https://github.com/openthrottle/apex"));
        let web = repo("web", Some("https://github.com/openthrottle/web"));
        let tool = repo("tool", Some("git@github.com:acme/tool.git"));
        let scratch = repo("scratch", None);
        let projects = vec![
            project("Apex", &[&apex, &web], 5, busy(3, 2, 1, 9_000)),
            project("Site", &[&web], 2, busy(0, 0, 0, 3_000)),
            project("Tooling", &[&tool], 1, busy(1, 0, 0, 7_000)),
            project("Notes", &[&scratch], 0, PlanActivity::default()),
            project("Fresh", &[], 0, PlanActivity::default()),
        ];
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects,
            repositories: vec![apex, web, tool, scratch],
        });
        catalog
    }

    fn mark(
        catalog: &mut Catalog,
        name: &str,
        change: impl FnOnce(&mut ot_client::domain::Project),
    ) {
        let mut summary = catalog
            .all_projects()
            .iter()
            .find(|p| p.project.name == name)
            .expect("project")
            .clone();
        change(&mut summary.project);
        catalog.put_project(summary);
    }

    fn names(view: &ProjectsView) -> Vec<&str> {
        view.rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn owners_are_read_from_https_and_scp_remotes() {
        assert_eq!(
            owner_of("https://github.com/openthrottle/apex").as_deref(),
            Some("openthrottle")
        );
        assert_eq!(
            owner_of("git@github.com:acme/tool.git").as_deref(),
            Some("acme")
        );
        assert_eq!(owner_of("https://github.com/lonely"), None);
        assert_eq!(owner_of("not a url"), None);
    }

    #[test]
    fn groups_run_needs_setup_first_then_owners_then_local() {
        let view = list_view(&fixture(), &ProjectsList::default(), true, 10_000);
        let labels: Vec<&str> = view.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["Needs setup", "acme", "openthrottle", "Local"]);
        assert_eq!(view.groups[0].tone, Tone::Warning);
        assert!(view.groups.iter().all(|g| g.show_header));
        assert_eq!(names(&view), ["Fresh", "Tooling", "Apex", "Site", "Notes"]);
        assert_eq!(view.groups[2].count, 2);
    }

    #[test]
    fn no_grouping_is_one_headerless_group_by_name() {
        let mut list = ProjectsList::default();
        list.update(ProjectsInput::SetGroupBy {
            group_by: ProjectsGroupBy::None,
        });
        let view = list_view(&fixture(), &list, true, 10_000);
        assert_eq!(view.groups.len(), 1);
        assert!(!view.groups[0].show_header);
        assert_eq!(names(&view), ["Apex", "Fresh", "Notes", "Site", "Tooling"]);
    }

    #[test]
    fn sorting_by_updated_puts_the_newest_activity_first_inside_each_group() {
        let mut list = ProjectsList::default();
        list.update(ProjectsInput::SetSort {
            sort: ProjectsSort::Updated,
        });
        let view = list_view(&fixture(), &list, true, 10_000);
        // openthrottle: Apex (9s) before Site (3s).
        assert_eq!(names(&view), ["Fresh", "Tooling", "Apex", "Site", "Notes"]);
        list.update(ProjectsInput::SetGroupBy {
            group_by: ProjectsGroupBy::None,
        });
        let flat = list_view(&fixture(), &list, true, 10_000);
        assert_eq!(names(&flat), ["Apex", "Tooling", "Site", "Fresh", "Notes"]);
    }

    #[test]
    fn a_pinned_project_leads_however_the_list_is_grouped() {
        let mut catalog = fixture();
        mark(&mut catalog, "Tooling", |p| {
            p.pinned_at = Some(UnixMillis(9));
        });
        let view = list_view(&catalog, &ProjectsList::default(), true, 0);
        assert_eq!(names(&view), ["Tooling", "Fresh", "Apex", "Site", "Notes"]);
        assert_eq!(view.groups[0].label, "Pinned");
        assert!(view.rows[0].pinned);
        let mut list = ProjectsList::default();
        list.update(ProjectsInput::SetGroupBy {
            group_by: ProjectsGroupBy::None,
        });
        let flat = list_view(&catalog, &list, true, 0);
        assert_eq!(names(&flat), ["Tooling", "Apex", "Fresh", "Notes", "Site"]);
        assert!(flat.groups.iter().all(|g| g.show_header));
    }

    #[test]
    fn an_archived_project_is_only_in_its_own_tab_and_comes_back_pinned() {
        let mut catalog = fixture();
        mark(&mut catalog, "Fresh", |p| {
            p.pinned_at = Some(UnixMillis(8));
            p.archived_at = Some(UnixMillis(9));
        });
        let mut list = ProjectsList::default();
        let view = list_view(&catalog, &list, true, 0);
        assert!(!names(&view).contains(&"Fresh"));
        assert_eq!(
            view.tabs.iter().map(|t| t.count).collect::<Vec<_>>(),
            [4, 2, 0, 1]
        );
        assert_eq!(needs_setup_note(&catalog.projects()), None);
        list.update(ProjectsInput::SetTab {
            tab: ProjectsTab::Archived,
        });
        let archived = list_view(&catalog, &list, true, 0);
        assert_eq!(names(&archived), ["Fresh"]);
        assert_eq!(archived.rows[0].archived_label.as_deref(), Some("Archived"));
        assert!(!archived.rows[0].pinned);
        mark(&mut catalog, "Fresh", |p| p.archived_at = None);
        let back = list_view(&catalog, &ProjectsList::default(), true, 0);
        assert_eq!(names(&back)[0], "Fresh");
    }

    #[test]
    fn tabs_count_every_project_whatever_the_filter() {
        let mut list = ProjectsList::default();
        list.update(ProjectsInput::SetFilter {
            text: "apex".to_owned(),
        });
        let view = list_view(&fixture(), &list, true, 0);
        let counts: Vec<(&str, u32)> = view
            .tabs
            .iter()
            .map(|t| (t.label.as_str(), t.count))
            .collect();
        assert_eq!(
            counts,
            [
                ("All", 5),
                ("With open plans", 2),
                ("Needs setup", 1),
                ("Archived", 0)
            ]
        );
        assert!(view.tabs[0].selected);
    }

    #[test]
    fn a_tab_shows_only_its_projects() {
        let mut list = ProjectsList::default();
        list.update(ProjectsInput::SetTab {
            tab: ProjectsTab::WithOpenPlans,
        });
        assert_eq!(
            names(&list_view(&fixture(), &list, true, 0)),
            ["Tooling", "Apex"]
        );
        list.update(ProjectsInput::SetTab {
            tab: ProjectsTab::NeedsSetup,
        });
        let view = list_view(&fixture(), &list, true, 0);
        assert_eq!(names(&view), ["Fresh"]);
        assert!(view.rows[0].needs_setup);
    }

    #[test]
    fn the_filter_matches_names_repositories_and_owners_ignoring_case() {
        let mut list = ProjectsList::default();
        let filtered = |list: &ProjectsList| {
            list_view(&fixture(), list, true, 0)
                .rows
                .into_iter()
                .map(|r| r.name)
                .collect::<Vec<_>>()
        };
        list.update(ProjectsInput::SetFilter {
            text: "  SITE ".to_owned(),
        });
        assert_eq!(filtered(&list), ["Site"]);
        list.update(ProjectsInput::SetFilter {
            text: "acme".to_owned(),
        });
        assert_eq!(filtered(&list), ["Tooling"]);
        list.update(ProjectsInput::SetFilter {
            text: "web".to_owned(),
        });
        assert_eq!(filtered(&list), ["Apex", "Site"]);
        list.update(ProjectsInput::SetFilter {
            text: "zzz".to_owned(),
        });
        let view = list_view(&fixture(), &list, true, 0);
        assert_eq!(
            view.empty_message.as_deref(),
            Some("No projects match \u{201c}zzz\u{201d}.")
        );
        assert!(view.groups.is_empty());
    }

    #[test]
    fn rows_carry_every_label_a_view_draws() {
        let view = list_view(
            &fixture(),
            &ProjectsList::default(),
            true,
            9_000 + 3 * 3_600_000,
        );
        let apex = view.rows.iter().find(|r| r.name == "Apex").expect("apex");
        let work = apex.open_work.as_ref().expect("open work");
        assert_eq!(work.label, "2 running \u{b7} 1 blocked");
        assert_eq!(work.tone, Tone::Warning);
        assert_eq!(apex.repository_label.as_deref(), Some("apex +1"));
        assert_eq!(apex.plans_label, "5 plans");
        assert_eq!(apex.updated_label.as_deref(), Some("3 h ago"));
        assert_eq!(apex.compact.name, "Apex");
        assert_eq!(apex.compact.open_work, apex.open_work);
        assert_eq!(apex.compact.plans_label, "5 plans");
        let tooling = view
            .rows
            .iter()
            .find(|r| r.name == "Tooling")
            .expect("tooling");
        let work = tooling.open_work.as_ref().expect("open work");
        assert_eq!(
            (work.label.as_str(), work.tone),
            ("1 up next", Tone::Neutral)
        );
        let site = view.rows.iter().find(|r| r.name == "Site").expect("site");
        assert_eq!(site.open_work, None);
        let fresh = view.rows.iter().find(|r| r.name == "Fresh").expect("fresh");
        assert_eq!(
            (fresh.repository_label.clone(), fresh.updated_label.clone()),
            (None, None)
        );
        assert!(view.columns.open_work && view.columns.repository && view.columns.updated);
        assert_eq!(view.key_hints[0].keys, "J K");
    }

    #[test]
    fn a_running_only_project_reads_active() {
        let r = repo("a", None);
        let p = project("A", &[&r], 1, busy(1, 1, 0, 1));
        let work = open_work_of(&p).expect("open");
        assert_eq!(
            (work.label.as_str(), work.tone),
            ("1 running", Tone::Active)
        );
    }

    #[test]
    fn the_list_order_is_the_drawn_order() {
        let catalog = fixture();
        let list = ProjectsList::default();
        let view = list_view(&catalog, &list, true, 0);
        let drawn: Vec<String> = view.rows.iter().map(|r| r.id.clone()).collect();
        assert_eq!(ordered_ids(&catalog, &list), drawn);
    }
}
