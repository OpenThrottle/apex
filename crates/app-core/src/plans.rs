//! The plans list: plans, each with its status, task progress and what it is doing now, a page at
//! a time. The status filter, the title filter and the sort are applied by the daemon: the list
//! pages, so a client holding some pages cannot know what the rest hold.

use ot_client::domain::{PlanId, PlanListItem, PlanSort, ProjectId, TaskId, WorkStatus};
use ot_client::{Cursor, PlanPage};
use serde::{Deserialize, Serialize};

use crate::badge::ProjectRefView;
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, progress, run_label, work_label};
use crate::effect::Effect;
use crate::plan_state::{PlanGroup, PlanRowActionView, PlanState, plan_state, row_action};
use crate::project_picker::{ProjectChoice, project_choices};

/// A plan with the statuses of its tasks: what the list needs to show progress.
pub type PlanSnapshot = PlanListItem;

fn done(row: &PlanSnapshot) -> usize {
    row.tasks.iter().filter(|(_, s)| s.is_resolved()).count()
}

/// Which plans the list shows. Every plan status belongs to exactly one filter but `Active` and
/// `All`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanFilter {
    /// `IN_PROGRESS`, `PENDING`, `QUEUED`, `BACKLOG` and `BLOCKED`: not finished, not dropped.
    #[default]
    Active,
    All,
    /// `IN_PROGRESS`.
    InProgress,
    /// `PENDING`, `QUEUED` and `BACKLOG`: not started.
    Pending,
    Blocked,
    Completed,
    /// `CANCELED`, `SKIPPED` and `PROMOTED`: ended without completing.
    Closed,
}

impl PlanFilter {
    pub const ALL: [Self; 7] = [
        Self::Active,
        Self::All,
        Self::InProgress,
        Self::Pending,
        Self::Blocked,
        Self::Completed,
        Self::Closed,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::All => "All",
            Self::InProgress => "In progress",
            Self::Pending => "Pending",
            Self::Blocked => "Blocked",
            Self::Completed => "Completed",
            Self::Closed => "Closed",
        }
    }

    #[must_use]
    pub const fn matches(self, status: WorkStatus) -> bool {
        match self {
            Self::All => true,
            Self::Active => matches!(
                status,
                WorkStatus::InProgress
                    | WorkStatus::Pending
                    | WorkStatus::Queued
                    | WorkStatus::Backlog
                    | WorkStatus::Blocked
            ),
            Self::InProgress => matches!(status, WorkStatus::InProgress),
            Self::Pending => matches!(
                status,
                WorkStatus::Pending | WorkStatus::Queued | WorkStatus::Backlog
            ),
            Self::Blocked => matches!(status, WorkStatus::Blocked),
            Self::Completed => matches!(status, WorkStatus::Completed),
            Self::Closed => matches!(
                status,
                WorkStatus::Canceled | WorkStatus::Skipped | WorkStatus::Promoted
            ),
        }
    }

    /// The statuses to ask the daemon for: `None` (every plan) for `All`.
    #[must_use]
    pub fn statuses(self) -> Option<Vec<WorkStatus>> {
        (self != Self::All).then(|| {
            WorkStatus::ALL
                .into_iter()
                .filter(|status| self.matches(*status))
                .collect()
        })
    }

    /// How many plans this filter shows, from the daemon's per-status counts.
    #[must_use]
    pub fn count(self, counts: &[(WorkStatus, u32)]) -> u32 {
        counts
            .iter()
            .filter(|(status, _)| self.matches(*status))
            .map(|(_, n)| n)
            .sum()
    }
}

/// How long typing in the title filter pauses before the daemon is asked for the matching plans.
pub const TITLE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);

/// What can happen to the plans list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The screen came into view: show what is known, refresh it.
    Opened,
    /// Reload the first page, dropping the pages after it.
    Refresh,
    /// Show another filter: its first page is loaded from the daemon.
    SetFilter(PlanFilter),
    /// Show only one project's plans (`None`: every project's): its first page is loaded.
    SetProject(Option<ProjectId>),
    /// Show only the plans with no project (`false`: back to every project's): its first page is
    /// loaded. Choosing a project clears it, and it clears the project.
    SetNoProject(bool),
    /// Show only plans whose title contains this, ignoring case (blank: every plan): its first
    /// page is loaded.
    SetTitle(String),
    /// The typing pause after `SetTitle` with this token ended: the first page is loaded, unless
    /// the title changed again since.
    TitleDebounced { token: u64 },
    /// Order the plans another way: the first page is loaded.
    SetSort(PlanSort),
    /// Group the rows under headers, or list them flat. Nothing is loaded.
    SetGrouped(bool),
    /// Load the page after the last one loaded.
    LoadMore,
    /// A page arrived. `generation` and `more` echo the [`Effect::LoadPlans`] that asked for it:
    /// a page asked for before the latest refresh or filter change is dropped.
    Loaded {
        generation: u64,
        /// A continuation (appended), not a first page (which replaces the rows).
        more: bool,
        page: PlanPage,
    },
    LoadFailed {
        generation: u64,
        more: bool,
        failure: ClientFailure,
    },
    /// A task of some plan moved.
    TaskStatus {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
}

/// One plan row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanRowView {
    pub id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub category: String,
    /// Tasks that are resolved (done, skipped, canceled or promoted).
    pub done: u32,
    pub total: u32,
    /// e.g. "3 of 7 tasks done"; empty for a plan without tasks.
    pub progress_label: String,
    /// 0.0 to 1.0.
    pub progress: f32,
    pub is_active: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// The plan's project, for the badge on the row; `None` for a plan without one.
    pub project: Option<ProjectRefView>,
    /// What the plan is doing now: its group, tone and state note.
    pub state: PlanState,
    /// The newest run's status ("Running", "Stalled"…) and its tone; `None` for a plan never run.
    pub latest_run_label: Option<String>,
    pub latest_run_tone: Option<Tone>,
    /// The repository's name: the plan's own, else its project's only active one.
    pub repository: Option<String>,
    /// The newest run's branch.
    pub branch: Option<String>,
    /// Category, project, repository and branch, whichever the plan has, as one line.
    pub meta: String,
    /// The inline action (Resume or Open) a row that needs you carries.
    pub action: Option<PlanRowActionView>,
    /// What keeps the plan from a new loop: "Loop running", "Waiting for a slot", "In Queue · 2",
    /// "Running in Nightly", "Failed in Nightly". Set by the app, which holds the loops.
    pub loop_label: Option<String>,
    /// "Start loop" (and "Add to chain") would do something: nothing holds the plan, it has work
    /// left and the daemon is reachable.
    pub can_start_loop: bool,
    /// Ticked in the multi-select mode (set by the app, which holds the selection).
    pub selected: bool,
}

/// The rows of one group of the list, under its header.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanGroupView {
    pub group: PlanGroup,
    pub label: String,
    pub rows: Vec<PlanRowView>,
}

/// Rows under their group headers, in the order Needs you, Running, Queued, Up next, Completed; a group
/// with no rows is left out, and each group keeps the rows' order.
#[must_use]
pub fn group_rows(rows: &[PlanRowView]) -> Vec<PlanGroupView> {
    PlanGroup::ALL
        .into_iter()
        .filter_map(|group| {
            let mut rows: Vec<PlanRowView> = rows
                .iter()
                .filter(|r| r.state.group == group)
                .cloned()
                .collect();
            if group == PlanGroup::Queued {
                rows.sort_by_key(|r| r.state.queue_sort_key());
            }
            (!rows.is_empty()).then(|| PlanGroupView {
                group,
                label: group.label().to_owned(),
                rows,
            })
        })
        .collect()
}

/// A filter chip with its count.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterChipView {
    pub filter: PlanFilter,
    pub label: String,
    /// How many plans the filter would show, across every plan the project and title filters
    /// keep, not just the loaded pages.
    pub count: u32,
    pub selected: bool,
}

/// One choice of the sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortOptionView {
    pub sort: PlanSort,
    pub label: String,
    pub selected: bool,
}

/// The sort choices, in the menu's order.
const SORTS: [(PlanSort, &str); 3] = [
    (PlanSort::Updated, "Last updated"),
    (PlanSort::Created, "Created"),
    (PlanSort::Title, "Title"),
];

/// The sort menu's choices, `sort` selected.
fn sort_options(sort: PlanSort) -> Vec<SortOptionView> {
    SORTS
        .iter()
        .map(|&(s, label)| SortOptionView {
            sort: s,
            label: label.to_owned(),
            selected: s == sort,
        })
        .collect()
}

/// Category, project, repository and branch, whichever the plan has, joined by " · ".
fn meta_line(
    category: &str,
    project: Option<&ProjectRefView>,
    repository: Option<&str>,
    branch: Option<&str>,
) -> String {
    let mut parts: Vec<&str> = vec![category];
    parts.extend(project.map(|p| p.name.as_str()));
    parts.extend(repository);
    parts.extend(branch);
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

/// The plans list, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct PlansView {
    /// In the list's sort, already filtered: the pages loaded so far.
    pub rows: Vec<PlanRowView>,
    /// `rows` under their group headers.
    pub groups: Vec<PlanGroupView>,
    pub filters: Vec<FilterChipView>,
    pub filter: PlanFilter,
    /// The title filter as typed; empty when there is none.
    pub title: String,
    pub sort: PlanSort,
    /// The sort choices in the menu's order, the current one selected.
    pub sort_options: Vec<SortOptionView>,
    /// Rows sit under group headers (the default); off, one flat list.
    pub grouped: bool,
    /// Every project, by name: the project filter's choices. Empty until some are loaded.
    pub projects: Vec<ProjectRefView>,
    /// The project the list is limited to, when it is.
    pub project_filter: Option<ProjectRefView>,
    /// The list is limited to the plans with no project.
    pub no_project_filter: bool,
    /// The project picker's choices: each with its owner and repository, and its place among the
    /// recently picked ones (`project_items` makes the popover's rows of them).
    pub project_choices: Vec<ProjectChoice>,
    /// Every plan the daemon holds that the project and title filters keep, whatever the status
    /// filter.
    pub total: u32,
    pub loading: bool,
    /// There are plans after the last row.
    pub has_more: bool,
    /// Asking for the next page (`Intent::LoadMorePlans`) would do something now.
    pub can_load_more: bool,
    /// The next page is on its way.
    pub loading_more: bool,
    /// The daemon is unreachable, so the rows are saved data. A load in flight is `loading`.
    pub stale: bool,
    /// Why there is nothing to show, when there is nothing.
    pub empty_message: Option<String>,
    /// The multi-select mode and its Queue bar (set by the app, which holds the selection).
    pub selection: crate::loops::PlanSelectionView,
}

/// What the offline cache keeps of the list: its first page, the counts and the filter they are
/// for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlansSnapshot {
    pub filter: PlanFilter,
    #[serde(default)]
    pub project: Option<ProjectId>,
    /// Only the plans with no project.
    #[serde(default)]
    pub no_project: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_sort")]
    pub sort: PlanSort,
    pub rows: Vec<PlanSnapshot>,
    pub counts: Vec<(WorkStatus, u32)>,
}

/// The list's own default order (the daemon's, for a call naming none, is by creation).
const fn default_sort() -> PlanSort {
    PlanSort::Updated
}

impl Default for PlansSnapshot {
    fn default() -> Self {
        Self {
            filter: PlanFilter::default(),
            project: None,
            no_project: false,
            title: String::new(),
            sort: default_sort(),
            rows: Vec::new(),
            counts: Vec::new(),
        }
    }
}

/// One plan row, ready to draw.
pub(crate) fn plan_row(r: &PlanSnapshot, catalog: &Catalog) -> PlanRowView {
    let (done, total) = (done(r), r.tasks.len());
    let (progress_label, progress) = progress(done, total);
    let state = plan_state(r);
    let project = r
        .plan
        .project_id
        .and_then(|id| catalog.project(id))
        .map(|p| ProjectRefView::of(&p.project));
    let repository = repository_name(r, catalog);
    let branch = r.latest_run.as_ref().and_then(|run| run.branch.clone());
    let meta = meta_line(
        &r.plan.category,
        project.as_ref(),
        repository.as_deref(),
        branch.as_deref(),
    );
    PlanRowView {
        id: r.plan.id.to_string(),
        title: r.plan.title.clone(),
        status_label: work_label(r.plan.status).to_owned(),
        tone: Tone::of_work(r.plan.status),
        category: r.plan.category.clone(),
        done: done as u32,
        total: total as u32,
        progress_label,
        progress,
        is_active: r.plan.status == WorkStatus::InProgress,
        created_at_ms: r.plan.created_at.0,
        updated_at_ms: r.plan.updated_at.0,
        project,
        action: row_action(&state),
        state,
        latest_run_label: r
            .latest_run
            .as_ref()
            .map(|run| run_label(run.status).to_owned()),
        latest_run_tone: r.latest_run.as_ref().map(|run| Tone::of_run(run.status)),
        repository,
        branch,
        meta,
        loop_label: None,
        can_start_loop: false,
        selected: false,
    }
}

/// The name of the plan's repository: its own, else its project's only active one.
fn repository_name(r: &PlanSnapshot, catalog: &Catalog) -> Option<String> {
    if let Some(repository) = r
        .plan
        .repository_id
        .as_deref()
        .and_then(|id| catalog.repository_by_text(id))
    {
        return Some(repository.name.clone());
    }
    let mut active = catalog
        .project_repositories(r.plan.project_id?)
        .into_iter()
        .filter(|repository| repository.archived_at.is_none());
    match (active.next(), active.next()) {
        (Some(only), None) => Some(only.name.clone()),
        _ => None,
    }
}

/// Whether `title` contains `needle`, ignoring case; a blank needle matches every title.
fn title_matches(title: &str, needle: &str) -> bool {
    let needle = needle.trim();
    needle.is_empty() || title.to_lowercase().contains(&needle.to_lowercase())
}

#[derive(Debug)]
pub struct PlansScreen {
    /// The pages loaded so far, in the daemon's order.
    rows: Vec<PlanSnapshot>,
    /// How many of `rows` came in the first page: what the cache keeps.
    first_page: usize,
    /// Where the next page starts; `None` when the last page is loaded (or nothing is).
    next: Option<Cursor>,
    /// Plans per status across every plan, from the last page loaded.
    counts: Vec<(WorkStatus, u32)>,
    filter: PlanFilter,
    project: Option<ProjectId>,
    /// Only the plans with no project; never set with `project`.
    no_project: bool,
    title: String,
    /// Bumped by every `SetTitle`: only the last one's pause loads (plan f7745a8b).
    title_token: u64,
    sort: PlanSort,
    /// Show rows under group headers; a view preference, kept only while the app runs.
    grouped: bool,
    /// Bumped by every first-page load, so a page asked for before it is dropped.
    generation: u64,
    loading: bool,
    loading_more: bool,
    /// Showing data restored from the cache; the first load replaces it.
    from_cache: bool,
    online: bool,
    error: Option<String>,
}

impl Default for PlansScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl PlansScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            first_page: 0,
            next: None,
            counts: Vec::new(),
            filter: PlanFilter::Active,
            project: None,
            no_project: false,
            title: String::new(),
            title_token: 0,
            sort: default_sort(),
            grouped: true,
            generation: 0,
            loading: false,
            loading_more: false,
            from_cache: false,
            online: false,
            error: None,
        }
    }

    pub(crate) fn restore(&mut self, snapshot: PlansSnapshot) {
        self.from_cache = !snapshot.rows.is_empty();
        self.first_page = snapshot.rows.len();
        self.rows = snapshot.rows;
        self.counts = snapshot.counts;
        self.filter = snapshot.filter;
        self.project = snapshot.project;
        self.no_project = snapshot.no_project && snapshot.project.is_none();
        self.title = snapshot.title;
        self.sort = snapshot.sort;
        self.next = None;
    }

    /// Tasks done and in all, of a loaded plan row.
    pub(crate) fn plan_progress(&self, plan_id: PlanId) -> Option<(usize, usize)> {
        self.rows
            .iter()
            .find(|r| r.plan.id == plan_id)
            .map(|r| (done(r), r.tasks.len()))
    }

    /// A loaded plan row.
    pub(crate) fn row(&self, plan_id: PlanId) -> Option<&PlanSnapshot> {
        self.rows.iter().find(|r| r.plan.id == plan_id)
    }

    /// The title of a loaded plan row.
    pub(crate) fn plan_title(&self, plan_id: PlanId) -> Option<&str> {
        self.rows
            .iter()
            .find(|r| r.plan.id == plan_id)
            .map(|r| r.plan.title.as_str())
    }

    pub(crate) fn snapshot(&self) -> PlansSnapshot {
        PlansSnapshot {
            filter: self.filter,
            project: self.project,
            no_project: self.no_project,
            title: self.title.clone(),
            sort: self.sort,
            rows: self.rows.iter().take(self.first_page).cloned().collect(),
            counts: self.counts.clone(),
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.loading_more = false;
        }
    }

    /// Ask for the first page of the current filter, superseding any page on its way.
    fn load_first_page(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        self.loading_more = false;
        vec![Effect::LoadPlans {
            filter: self.filter,
            project_id: self.project,
            no_project: self.no_project,
            title: self.title.clone(),
            sort: self.sort,
            after: None,
            generation: self.generation,
        }]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => self.load_first_page(),
            Event::SetFilter(filter) => {
                if filter == self.filter {
                    return Vec::new();
                }
                self.filter = filter;
                // The loaded rows stay, filtered here, until the filter's first page replaces
                // them; they cannot be continued under another filter.
                self.next = None;
                self.load_first_page()
            }
            Event::SetProject(project) => {
                if project == self.project && !self.no_project {
                    return Vec::new();
                }
                self.project = project;
                self.no_project = false;
                self.next = None;
                self.load_first_page()
            }
            Event::SetNoProject(no_project) => {
                if no_project == self.no_project {
                    return Vec::new();
                }
                self.no_project = no_project;
                self.project = None;
                self.next = None;
                self.load_first_page()
            }
            Event::SetTitle(title) => {
                if title == self.title {
                    return Vec::new();
                }
                // The held rows narrow at once (`view` filters them); the daemon is asked once
                // typing pauses, not per keystroke.
                self.title = title;
                self.title_token += 1;
                vec![Effect::PlansTitleDebounce {
                    token: self.title_token,
                    delay: TITLE_DEBOUNCE,
                }]
            }
            Event::TitleDebounced { token } => {
                if token != self.title_token {
                    return Vec::new();
                }
                self.next = None;
                self.load_first_page()
            }
            Event::SetSort(sort) => {
                if sort == self.sort {
                    return Vec::new();
                }
                self.sort = sort;
                self.next = None;
                self.load_first_page()
            }
            Event::SetGrouped(grouped) => {
                self.grouped = grouped;
                Vec::new()
            }
            Event::LoadMore => match &self.next {
                Some(after) if self.online && !self.loading && !self.loading_more => {
                    self.loading_more = true;
                    vec![Effect::LoadPlans {
                        filter: self.filter,
                        project_id: self.project,
                        no_project: self.no_project,
                        title: self.title.clone(),
                        sort: self.sort,
                        after: Some(after.clone()),
                        generation: self.generation,
                    }]
                }
                _ => Vec::new(),
            },
            Event::Loaded {
                generation,
                more,
                page,
            } => {
                if generation != self.generation || (more && !self.loading_more) {
                    return Vec::new();
                }
                let PlanPage { page, counts } = page;
                self.next = page.next;
                self.counts = counts;
                self.error = None;
                if more {
                    self.loading_more = false;
                    let rows = page
                        .items
                        .into_iter()
                        .filter(|item| self.rows.iter().all(|row| row.plan.id != item.plan.id))
                        .collect::<Vec<_>>();
                    self.rows.extend(rows);
                    Vec::new()
                } else {
                    self.loading = false;
                    self.from_cache = false;
                    self.rows = page.items;
                    self.first_page = self.rows.len();
                    vec![Effect::Persist]
                }
            }
            Event::LoadFailed {
                generation,
                more,
                failure,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                if more {
                    self.loading_more = false;
                } else {
                    self.loading = false;
                }
                self.error = failure.display();
                Vec::new()
            }
            Event::TaskStatus {
                plan_id,
                task_id,
                status,
            } => {
                if let Some(row) = self.rows.iter_mut().find(|r| r.plan.id == plan_id) {
                    match row.tasks.iter_mut().find(|(id, _)| *id == task_id) {
                        Some((_, current)) => *current = status,
                        None => {
                            row.tasks.push((task_id, status));
                            // A task added since the page loaded has no title yet.
                            row.task_titles.resize(row.tasks.len(), String::new());
                        }
                    }
                }
                Vec::new()
            }
        }
    }

    /// Plans not finished and not dropped (the Active filter), from the daemon's counts: the
    /// Plans tab's count. From the cache until the first load.
    pub(crate) fn active_total(&self) -> u32 {
        PlanFilter::Active.count(&self.counts)
    }

    /// The last load's failure, until one succeeds.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The list without a catalog: no project badges.
    #[must_use]
    pub fn view(&self) -> PlansView {
        self.view_in(&Catalog::default(), &[])
    }

    #[must_use]
    pub fn view_in(&self, catalog: &Catalog, recent_projects: &[String]) -> PlansView {
        // The daemon filters and sorts; doing both here too covers rows kept across a change
        // until its first page arrives, and a change made offline.
        let mut held: Vec<&PlanSnapshot> = self
            .rows
            .iter()
            .filter(|r| self.filter.matches(r.plan.status))
            .filter(|r| self.project.is_none_or(|p| r.plan.project_id == Some(p)))
            .filter(|r| !self.no_project || r.plan.project_id.is_none())
            .filter(|r| title_matches(&r.plan.title, &self.title))
            .collect();
        match self.sort {
            PlanSort::Created => {
                held.sort_by_key(|r| std::cmp::Reverse((r.plan.created_at, r.plan.id)));
            }
            PlanSort::Updated => {
                held.sort_by_key(|r| std::cmp::Reverse((r.plan.updated_at, r.plan.id)));
            }
            PlanSort::Title => held.sort_by_key(|r| (r.plan.title.to_lowercase(), r.plan.id)),
        }
        let mut rows: Vec<PlanRowView> = held.into_iter().map(|r| plan_row(r, catalog)).collect();
        if !self.online {
            for action in rows.iter_mut().filter_map(|r| r.action.as_mut()) {
                action.disabled_reason = Some(OFFLINE_REASON.to_owned());
            }
        }
        let total = PlanFilter::All.count(&self.counts);
        let searching = !self.title.trim().is_empty();
        let empty_message = rows.is_empty().then(|| {
            if self.loading {
                "Loading plans…".to_owned()
            } else if searching {
                format!("No plans match “{}”", self.title.trim())
            } else if total == 0 && self.rows.is_empty() {
                "No plans yet".to_owned()
            } else {
                format!("No {} plans", self.filter.label().to_lowercase())
            }
        });
        let has_more = self.next.is_some();
        PlansView {
            filters: PlanFilter::ALL
                .into_iter()
                .map(|filter| FilterChipView {
                    filter,
                    label: filter.label().to_owned(),
                    count: filter.count(&self.counts),
                    selected: filter == self.filter,
                })
                .collect(),
            groups: if self.grouped {
                group_rows(&rows)
            } else {
                Vec::new()
            },
            rows,
            grouped: self.grouped,
            filter: self.filter,
            title: self.title.clone(),
            sort: self.sort,
            sort_options: sort_options(self.sort),
            projects: catalog
                .projects()
                .iter()
                .map(|p| ProjectRefView::of(&p.project))
                .collect(),
            project_filter: self
                .project
                .and_then(|id| catalog.project(id))
                .map(|p| ProjectRefView::of(&p.project)),
            no_project_filter: self.no_project,
            project_choices: project_choices(catalog, recent_projects),
            total,
            loading: self.loading,
            has_more,
            can_load_more: has_more && self.online && !self.loading && !self.loading_more,
            loading_more: self.loading_more,
            stale: !self.online,
            empty_message,
            selection: crate::loops::PlanSelectionView::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::plan_state::PlanGroup;
    use ot_client::Page;
    use ot_client::domain::UnixMillis;

    use super::*;
    use crate::testing::plan;

    #[test]
    fn the_meta_line_joins_what_the_plan_has() {
        let (catalog, _) = crate::testing::catalog_with_project(&["Apex"], 0);
        let project = ProjectRefView::of(&catalog.projects()[0].project);
        assert_eq!(meta_line("feature", None, None, None), "feature");
        assert_eq!(
            meta_line("feature", Some(&project), Some("apex"), Some("main")),
            format!("feature · {} · apex · main", project.name)
        );
        assert_eq!(meta_line("", None, Some("apex"), None), "apex");
        assert_eq!(meta_line("", None, None, None), "");
    }

    #[test]
    fn the_sort_menu_selects_the_current_sort() {
        let labels: Vec<_> = sort_options(PlanSort::Title)
            .into_iter()
            .map(|o| (o.label, o.selected))
            .collect();
        assert_eq!(
            labels,
            [
                ("Last updated".to_owned(), false),
                ("Created".to_owned(), false),
                ("Title".to_owned(), true),
            ]
        );
    }

    /// A screen showing every plan, the default filter being Active.
    fn all_plans() -> PlansScreen {
        let mut screen = PlansScreen::new();
        screen.filter = PlanFilter::All;
        screen
    }

    fn snap(title: &str, status: WorkStatus, created: i64, tasks: &[WorkStatus]) -> PlanSnapshot {
        PlanSnapshot {
            plan: plan(title, status, created),
            tasks: tasks.iter().map(|s| (TaskId::new_v7(), *s)).collect(),
            task_titles: Vec::new(),
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        }
    }

    /// Counts as the daemon reports them: per status, ordered by name.
    fn counts_of(rows: &[PlanSnapshot]) -> Vec<(WorkStatus, u32)> {
        let mut counts: Vec<(WorkStatus, u32)> = Vec::new();
        for row in rows {
            match counts.iter_mut().find(|(s, _)| *s == row.plan.status) {
                Some((_, n)) => *n += 1,
                None => counts.push((row.plan.status, 1)),
            }
        }
        counts.sort_by_key(|(s, _)| s.as_str());
        counts
    }

    fn page(
        items: Vec<PlanSnapshot>,
        next: Option<Cursor>,
        counts: Vec<(WorkStatus, u32)>,
    ) -> PlanPage {
        PlanPage {
            page: Page { items, next },
            counts,
        }
    }

    fn cursor_after(row: &PlanSnapshot) -> Cursor {
        Cursor::new(row.plan.created_at, row.plan.id)
    }

    /// The one `LoadPlans` effect in `effects`.
    fn load(effects: &[Effect]) -> (PlanFilter, Option<Cursor>, u64) {
        match effects {
            [
                Effect::LoadPlans {
                    filter,
                    after,
                    generation,
                    ..
                },
            ] => (*filter, after.clone(), *generation),
            other => panic!("expected one LoadPlans, got {other:?}"),
        }
    }

    fn rows() -> Vec<PlanSnapshot> {
        vec![
            snap(
                "new",
                WorkStatus::InProgress,
                3,
                &[
                    WorkStatus::Completed,
                    WorkStatus::InProgress,
                    WorkStatus::Pending,
                ],
            ),
            snap("mid", WorkStatus::Pending, 2, &[]),
            snap("old", WorkStatus::Completed, 1, &[WorkStatus::Completed]),
        ]
    }

    /// Open the screen online and answer its first load with every row in one page.
    fn loaded(screen: &mut PlansScreen) -> Vec<PlanSnapshot> {
        let rows = rows();
        screen.set_online(true);
        let (_, _, generation) = load(&screen.update(Event::Opened));
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: page(rows.clone(), None, counts_of(&rows)),
        });
        rows
    }

    fn titles(screen: &PlansScreen) -> Vec<String> {
        screen.view().rows.into_iter().map(|r| r.title).collect()
    }

    #[test]
    fn opening_loads_the_first_page_only_when_online() {
        let mut screen = all_plans();
        assert_eq!(screen.update(Event::Opened), []);
        screen.set_online(true);
        let (filter, after, _) = load(&screen.update(Event::Opened));
        assert_eq!((filter, after), (PlanFilter::All, None));
        assert!(screen.view().loading);
        assert_eq!(
            screen.view().empty_message.as_deref(),
            Some("Loading plans…")
        );
    }

    #[test]
    fn plans_keep_the_daemon_order_with_progress() {
        let mut screen = all_plans();
        loaded(&mut screen);
        let view = screen.view();
        assert_eq!(titles(&screen), ["new", "mid", "old"]);
        assert_eq!(view.rows[0].progress_label, "1 of 3 tasks done");
        assert!((view.rows[0].progress - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(
            (view.rows[0].tone, view.rows[0].is_active),
            (Tone::Active, true)
        );
        assert_eq!(
            view.rows[1].progress_label, "",
            "no tasks, no progress text"
        );
        assert!(!view.stale);
        assert!(!view.has_more && !view.can_load_more);
    }

    #[test]
    fn load_more_appends_the_next_page_and_stops_at_the_last() {
        let mut screen = all_plans();
        screen.set_online(true);
        let all = rows();
        let counts = counts_of(&all);
        let (_, _, generation) = load(&screen.update(Event::Opened));
        let next = cursor_after(&all[1]);
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: page(all[..2].to_vec(), Some(next.clone()), counts.clone()),
        });
        let view = screen.view();
        assert!(view.has_more && view.can_load_more && !view.loading_more);
        assert_eq!(view.total, 3, "the total is every plan, not the page");

        let (filter, after, asked) = load(&screen.update(Event::LoadMore));
        assert_eq!(
            (filter, after, asked),
            (PlanFilter::All, Some(next), generation)
        );
        assert!(screen.view().loading_more && !screen.view().can_load_more);
        assert_eq!(screen.update(Event::LoadMore), [], "one page at a time");

        assert_eq!(
            screen.update(Event::Loaded {
                generation,
                more: true,
                page: page(all[2..].to_vec(), None, counts),
            }),
            [],
            "the cache keeps only the first page, so a continuation persists nothing"
        );
        assert_eq!(titles(&screen), ["new", "mid", "old"]);
        assert!(!screen.view().has_more);
        assert_eq!(
            screen.update(Event::LoadMore),
            [],
            "nothing after the last page"
        );
        assert_eq!(screen.snapshot().rows.len(), 2);
    }

    #[test]
    fn a_filter_reloads_from_the_daemon_and_drops_a_page_asked_for_before() {
        let mut screen = all_plans();
        screen.set_online(true);
        let all = rows();
        let counts = counts_of(&all);
        let (_, _, first) = load(&screen.update(Event::Opened));
        screen.update(Event::Loaded {
            generation: first,
            more: false,
            page: page(
                all[..1].to_vec(),
                Some(cursor_after(&all[0])),
                counts.clone(),
            ),
        });
        load(&screen.update(Event::LoadMore));

        let (filter, after, second) = load(&screen.update(Event::SetFilter(PlanFilter::Completed)));
        assert_eq!((filter, after), (PlanFilter::Completed, None));
        assert_ne!(second, first);
        assert_eq!(
            PlanFilter::Completed.statuses(),
            Some(vec![WorkStatus::Completed])
        );
        assert!(
            screen.view().rows.is_empty(),
            "loaded rows are filtered here meanwhile"
        );

        // The load-more asked for under All arrives late: dropped.
        screen.update(Event::Loaded {
            generation: first,
            more: true,
            page: page(all[1..].to_vec(), None, counts.clone()),
        });
        assert!(screen.view().rows.is_empty());
        screen.update(Event::Loaded {
            generation: second,
            more: false,
            page: page(all[2..].to_vec(), None, counts),
        });
        assert_eq!(titles(&screen), ["old"]);
        let view = screen.view();
        assert_eq!(view.total, 3);
        let chips: Vec<_> = view.filters.iter().map(|f| (f.filter, f.count)).collect();
        assert_eq!(chips[0], (PlanFilter::Active, 2));
        assert_eq!(chips[1], (PlanFilter::All, 3));
        assert_eq!(chips[5], (PlanFilter::Completed, 1));
        assert!(view.filters[5].selected);
        assert_eq!(screen.update(Event::SetFilter(PlanFilter::Completed)), []);
    }

    #[test]
    fn refresh_goes_back_to_page_one_and_drops_the_pages_after() {
        let mut screen = all_plans();
        screen.set_online(true);
        let all = rows();
        let counts = counts_of(&all);
        let (_, _, first) = load(&screen.update(Event::Opened));
        screen.update(Event::Loaded {
            generation: first,
            more: false,
            page: page(
                all[..1].to_vec(),
                Some(cursor_after(&all[0])),
                counts.clone(),
            ),
        });
        load(&screen.update(Event::LoadMore));
        screen.update(Event::Loaded {
            generation: first,
            more: true,
            page: page(
                all[1..2].to_vec(),
                Some(cursor_after(&all[1])),
                counts.clone(),
            ),
        });
        assert_eq!(titles(&screen).len(), 2);

        let (_, after, second) = load(&screen.update(Event::Refresh));
        assert_eq!(after, None);
        // A failure of the superseded generation changes nothing.
        screen.update(Event::LoadFailed {
            generation: first,
            more: true,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "late"),
        });
        assert_eq!(screen.error(), None);
        screen.update(Event::Loaded {
            generation: second,
            more: false,
            page: page(all[..1].to_vec(), Some(cursor_after(&all[0])), counts),
        });
        assert_eq!(titles(&screen), ["new"]);
        assert!(screen.view().has_more);
    }

    #[test]
    fn counts_follow_the_daemon_not_the_loaded_rows() {
        let mut screen = all_plans();
        screen.set_online(true);
        let (_, _, generation) = load(&screen.update(Event::Opened));
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: page(
                rows()[..1].to_vec(),
                Some(Cursor::new(UnixMillis(3), PlanId::new_v7())),
                vec![
                    (WorkStatus::Backlog, 4),
                    (WorkStatus::Canceled, 2),
                    (WorkStatus::InProgress, 7),
                    (WorkStatus::Pending, 1),
                ],
            ),
        });
        let view = screen.view();
        let chips: Vec<_> = view.filters.iter().map(|f| f.count).collect();
        assert_eq!(chips, [12, 14, 7, 5, 0, 0, 2]);
        assert_eq!(view.total, 14);
    }

    #[test]
    fn every_status_has_exactly_one_filter() {
        for status in WorkStatus::ALL {
            let n = PlanFilter::ALL
                .into_iter()
                .filter(|f| !matches!(f, PlanFilter::All | PlanFilter::Active) && f.matches(status))
                .count();
            assert_eq!(n, 1, "{status}");
        }
        assert_eq!(PlanFilter::All.statuses(), None);
    }

    #[test]
    fn a_status_event_moves_progress() {
        let mut screen = all_plans();
        let rows = loaded(&mut screen);
        let (plan_id, (task_id, _)) = (rows[0].plan.id, rows[0].tasks[1]);
        screen.update(Event::TaskStatus {
            plan_id,
            task_id,
            status: WorkStatus::Completed,
        });
        assert_eq!(screen.view().rows[0].progress_label, "2 of 3 tasks done");
    }

    #[test]
    fn restored_rows_are_stale_until_the_first_load() {
        let mut screen = all_plans();
        screen.set_online(true);
        let cached = vec![snap("cached", WorkStatus::Pending, 1, &[])];
        screen.restore(PlansSnapshot {
            filter: PlanFilter::Pending,
            project: None,
            no_project: false,
            title: String::new(),
            sort: PlanSort::Updated,
            counts: counts_of(&cached),
            rows: cached,
        });
        let view = screen.view();
        assert!(
            !view.stale && !view.loading,
            "cached rows online are not a problem: the first load refreshes them"
        );
        assert_eq!(
            (view.rows.len(), view.total, view.filter),
            (1, 1, PlanFilter::Pending)
        );
        assert!(!view.has_more, "a restored page cannot be continued");
        let (filter, _, generation) = load(&screen.update(Event::Opened));
        assert_eq!(
            filter,
            PlanFilter::Pending,
            "the restored filter is reloaded"
        );
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: page(Vec::new(), None, Vec::new()),
        });
        assert!(!screen.view().stale);
        assert_eq!(screen.view().empty_message.as_deref(), Some("No plans yet"));
    }

    #[test]
    fn failures_show_unless_the_daemon_is_just_unreachable() {
        let mut screen = all_plans();
        screen.set_online(true);
        let (_, _, generation) = load(&screen.update(Event::Opened));
        screen.update(Event::LoadFailed {
            generation,
            more: false,
            failure: ClientFailure::unreachable("gone"),
        });
        assert_eq!(screen.error(), None);
        assert!(!screen.view().loading);
        screen.update(Event::LoadFailed {
            generation,
            more: false,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "boom"),
        });
        assert_eq!(screen.error(), Some("boom"));
    }

    #[test]
    fn loading_is_not_stale() {
        let mut screen = all_plans();
        screen.set_online(true);
        let _ = screen.update(Event::Opened);
        let view = screen.view();
        assert!(
            view.loading && !view.stale,
            "a load in flight is only loading"
        );
        assert_eq!(screen.error(), None);
    }

    #[test]
    fn going_offline_marks_the_view_stale_and_keeps_the_rows() {
        let mut screen = all_plans();
        loaded(&mut screen);
        screen.set_online(false);
        let view = screen.view();
        assert!(view.stale);
        assert_eq!(view.rows.len(), 3);
        assert_eq!(screen.update(Event::Refresh), []);
        assert_eq!(
            screen.update(Event::SetFilter(PlanFilter::Completed)),
            [],
            "offline, a filter narrows what is loaded"
        );
        assert_eq!(titles(&screen), ["old"]);
    }

    #[test]
    fn active_is_the_default_filter_and_covers_unfinished_plans() {
        assert_eq!(PlanFilter::default(), PlanFilter::Active);
        assert_eq!(PlanFilter::ALL[0], PlanFilter::Active);
        assert_eq!(PlansScreen::new().view().filter, PlanFilter::Active);
        let mut active = PlanFilter::Active.statuses().unwrap_or_default();
        active.sort_by_key(|s| s.as_str());
        assert_eq!(
            active,
            [
                WorkStatus::Backlog,
                WorkStatus::Blocked,
                WorkStatus::InProgress,
                WorkStatus::Pending,
                WorkStatus::Queued,
            ]
        );
        for status in [
            WorkStatus::Completed,
            WorkStatus::Canceled,
            WorkStatus::Skipped,
            WorkStatus::Promoted,
        ] {
            assert!(!PlanFilter::Active.matches(status), "{status}");
        }
    }

    #[test]
    fn the_active_count_is_the_sum_of_its_statuses_in_the_daemons_counts() {
        let mut screen = PlansScreen::new();
        screen.set_online(true);
        let (filter, _, generation) = load(&screen.update(Event::Opened));
        assert_eq!(filter, PlanFilter::Active, "the first load asks for Active");
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: page(
                Vec::new(),
                None,
                vec![
                    (WorkStatus::Backlog, 4),
                    (WorkStatus::Blocked, 1),
                    (WorkStatus::Canceled, 2),
                    (WorkStatus::Completed, 9),
                    (WorkStatus::InProgress, 7),
                    (WorkStatus::Pending, 1),
                    (WorkStatus::Queued, 2),
                ],
            ),
        });
        let view = screen.view();
        let count = |f| view.filters.iter().find(|c| c.filter == f).map(|c| c.count);
        assert_eq!(count(PlanFilter::Active), Some(15));
        assert_eq!(count(PlanFilter::All), Some(26));
        assert_eq!(view.total, 26);
        assert!(view.filters[0].selected);
    }

    #[test]
    fn the_project_filter_reloads_and_the_counts_that_come_back_follow_it() {
        let mut screen = all_plans();
        screen.set_online(true);
        let project = ProjectId::new_v7();
        let (_, _, first) = load(&screen.update(Event::Opened));
        screen.update(Event::Loaded {
            generation: first,
            more: false,
            page: page(Vec::new(), None, vec![(WorkStatus::Pending, 9)]),
        });
        let effects = screen.update(Event::SetProject(Some(project)));
        let Some(Effect::LoadPlans {
            project_id,
            generation,
            ..
        }) = effects.first()
        else {
            panic!("expected a load, got {effects:?}");
        };
        assert_eq!(*project_id, Some(project));
        screen.update(Event::Loaded {
            generation: *generation,
            more: false,
            page: page(
                Vec::new(),
                None,
                vec![(WorkStatus::Pending, 2), (WorkStatus::Blocked, 1)],
            ),
        });
        let view = screen.view();
        assert_eq!(view.total, 3);
        assert_eq!(
            view.filters[0].count, 3,
            "Active follows the project's counts"
        );
    }

    #[test]
    fn the_no_project_filter_loads_unassigned_plans_and_excludes_a_project() {
        let mut screen = all_plans();
        screen.set_online(true);
        let project = ProjectId::new_v7();
        screen.update(Event::SetProject(Some(project)));
        let effects = screen.update(Event::SetNoProject(true));
        let Some(Effect::LoadPlans {
            project_id,
            no_project,
            ..
        }) = effects.first()
        else {
            panic!("expected a load, got {effects:?}");
        };
        assert_eq!((*project_id, *no_project), (None, true));
        assert!(screen.view().no_project_filter);
        assert!(screen.view().project_filter.is_none());
        assert!(screen.update(Event::SetNoProject(true)).is_empty());
        // Held rows are filtered here too, until the first page arrives.
        let mut screen = all_plans();
        screen.set_online(true);
        let mut with = snap("with", WorkStatus::Pending, 1, &[]);
        with.plan.project_id = Some(project);
        let without = snap("without", WorkStatus::Pending, 2, &[]);
        screen.restore(PlansSnapshot {
            filter: PlanFilter::All,
            no_project: true,
            counts: counts_of(&[with.clone(), without.clone()]),
            rows: vec![with, without],
            ..PlansSnapshot::default()
        });
        let titles: Vec<_> = screen.view().rows.into_iter().map(|r| r.title).collect();
        assert_eq!(titles, ["without"]);
        // Picking a project, or "All projects", clears it.
        let effects = screen.update(Event::SetProject(None));
        assert!(matches!(
            effects.first(),
            Some(Effect::LoadPlans {
                no_project: false,
                ..
            })
        ));
        assert!(!screen.view().no_project_filter);
    }

    fn state_row(
        title: &str,
        status: WorkStatus,
        run: Option<ot_client::domain::RunStatus>,
        updated: i64,
    ) -> PlanSnapshot {
        let mut row = snap(title, status, 1, &[WorkStatus::Completed, status]);
        row.plan.updated_at = UnixMillis(updated);
        row.task_titles = vec!["first".to_owned(), "second".to_owned()];
        row.latest_run = run.map(|status| ot_client::domain::PlanLatestRun {
            status,
            branch: Some(format!("plan/{title}")),
        });
        row
    }

    #[test]
    fn rows_are_grouped_needs_you_running_up_next_completed_keeping_their_order() {
        use ot_client::domain::RunStatus as R;
        let mut screen = PlansScreen::new();
        screen.set_online(true);
        let rows = vec![
            state_row("done", WorkStatus::Completed, Some(R::Failed), 9),
            state_row("queued", WorkStatus::Queued, None, 8),
            state_row("running", WorkStatus::InProgress, Some(R::InProgress), 7),
            state_row("blocked", WorkStatus::Blocked, None, 6),
            state_row("stale", WorkStatus::InProgress, Some(R::Stale), 5),
            state_row("failed", WorkStatus::Pending, Some(R::Failed), 4),
            state_row("backlog", WorkStatus::Backlog, None, 3),
        ];
        screen.restore(PlansSnapshot {
            filter: PlanFilter::All,
            rows: rows.clone(),
            counts: counts_of(&rows),
            ..PlansSnapshot::default()
        });
        let view = screen.view();
        let grouped: Vec<(PlanGroup, Vec<&str>)> = view
            .groups
            .iter()
            .map(|g| (g.group, g.rows.iter().map(|r| r.title.as_str()).collect()))
            .collect();
        assert_eq!(
            grouped,
            [
                (PlanGroup::NeedsYou, vec!["blocked", "stale", "failed"]),
                (PlanGroup::Running, vec!["running"]),
                (PlanGroup::UpNext, vec!["queued", "backlog"]),
                (PlanGroup::Completed, vec!["done"]),
            ]
        );
        assert_eq!(view.groups[0].label, "Needs you");
        assert_eq!(view.rows.len(), 7, "the flat rows stay");
        let stale = &view.groups[0].rows[1];
        assert_eq!(stale.state.note, "Stalled on task 2");
        assert_eq!(stale.latest_run_label.as_deref(), Some("Lost contact"));
        assert_eq!(stale.branch.as_deref(), Some("plan/stale"));
        let running = &view.groups[1].rows[0];
        assert_eq!(running.state.note, "Task 2 of 2 · second");
    }

    #[test]
    fn an_empty_group_is_left_out() {
        assert_eq!(group_rows(&[]), []);
        let mut screen = PlansScreen::new();
        let rows = vec![state_row("q", WorkStatus::Queued, None, 1)];
        screen.restore(PlansSnapshot {
            counts: counts_of(&rows),
            rows,
            ..PlansSnapshot::default()
        });
        let groups = screen.view().groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].group, PlanGroup::UpNext);
    }

    #[test]
    fn a_row_names_its_repository_from_the_plan_or_its_projects_only_one() {
        use ot_client::domain::{Repository, RepositoryId};
        let repo = |name: &str| Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        };
        let (apex, other) = (repo("apex"), repo("other"));
        let catalog = Catalog::default();
        let row = snap("p", WorkStatus::Pending, 1, &[]);
        assert_eq!(plan_row(&row, &catalog).repository, None);
        let mut own = row.clone();
        own.plan.repository_id = Some(apex.id.to_string());
        let mut loaded = Catalog::default();
        loaded.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![apex.clone(), other],
        });
        assert_eq!(plan_row(&own, &loaded).repository.as_deref(), Some("apex"));
    }

    #[test]
    fn picking_a_project_keeps_the_status_tab() {
        let mut screen = PlansScreen::new();
        screen.set_online(true);
        screen.update(Event::SetFilter(PlanFilter::Completed));
        screen.update(Event::SetProject(Some(ProjectId::new_v7())));
        let view = screen.view();
        assert_eq!(view.filter, PlanFilter::Completed);
        assert!(
            view.filters
                .iter()
                .any(|f| f.selected && f.filter == PlanFilter::Completed)
        );
    }

    #[test]
    fn a_title_filter_and_a_sort_are_asked_of_the_daemon_and_reload_the_first_page() {
        let mut screen = PlansScreen::new();
        screen.set_online(true);
        let ask = |effects: &[Effect]| match effects {
            [
                Effect::LoadPlans {
                    title,
                    sort,
                    after,
                    generation,
                    ..
                },
            ] => (title.clone(), *sort, after.clone(), *generation),
            other => panic!("expected one LoadPlans, got {other:?}"),
        };
        let (title, sort, _, first) = ask(&screen.update(Event::Opened));
        assert_eq!((title.as_str(), sort), ("", PlanSort::Updated));
        // Typing waits for a pause; only the last keystroke's pause loads.
        let debounced = |effects: Vec<Effect>| match effects.as_slice() {
            [Effect::PlansTitleDebounce { token, delay }] => {
                assert_eq!(*delay, TITLE_DEBOUNCE);
                *token
            }
            other => panic!("expected one PlansTitleDebounce, got {other:?}"),
        };
        let early = debounced(screen.update(Event::SetTitle("Ru".to_owned())));
        let token = debounced(screen.update(Event::SetTitle("Rust".to_owned())));
        assert_eq!(screen.update(Event::TitleDebounced { token: early }), []);
        let (title, sort, after, second) = ask(&screen.update(Event::TitleDebounced { token }));
        assert_eq!(
            (title.as_str(), sort, after),
            ("Rust", PlanSort::Updated, None)
        );
        assert_ne!(first, second);
        assert_eq!(screen.update(Event::SetTitle("Rust".to_owned())), []);
        let (title, sort, _, _) = ask(&screen.update(Event::SetSort(PlanSort::Title)));
        assert_eq!((title.as_str(), sort), ("Rust", PlanSort::Title));
        assert_eq!(screen.update(Event::SetSort(PlanSort::Title)), []);
        let view = screen.view();
        assert_eq!((view.title.as_str(), view.sort), ("Rust", PlanSort::Title));
    }

    #[test]
    fn held_rows_are_narrowed_and_sorted_here_until_the_reload_arrives() {
        // Offline, so nothing is loading: the held rows are all there is.
        let mut screen = all_plans();
        let held = rows();
        screen.restore(PlansSnapshot {
            filter: PlanFilter::All,
            counts: counts_of(&held),
            rows: held,
            ..PlansSnapshot::default()
        });
        screen.update(Event::SetTitle(" OL".to_owned()));
        assert_eq!(titles(&screen), ["old"], "case-insensitive contains");
        assert_eq!(screen.view().empty_message, None,);
        screen.update(Event::SetTitle("zzz".to_owned()));
        assert_eq!(
            screen.view().empty_message.as_deref(),
            Some("No plans match “zzz”")
        );
        screen.update(Event::SetTitle(String::new()));
        screen.update(Event::SetSort(PlanSort::Title));
        assert_eq!(titles(&screen), ["mid", "new", "old"]);
        screen.update(Event::SetSort(PlanSort::Created));
        assert_eq!(titles(&screen), ["new", "mid", "old"]);
    }
}
