//! The plans list: plans newest first, each with its status and task progress, a page at a time,
//! and a status filter the daemon applies.

use ot_client::domain::{PlanId, PlanListItem, ProjectId, TaskId, WorkStatus};
use ot_client::{Cursor, PlanPage};
use serde::{Deserialize, Serialize};

use crate::badge::ProjectRefView;
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{Tone, progress, work_label};
use crate::effect::Effect;

/// A plan with the statuses of its tasks: what the list needs to show progress.
pub type PlanSnapshot = PlanListItem;

fn done(row: &PlanSnapshot) -> usize {
    row.tasks.iter().filter(|(_, s)| s.is_resolved()).count()
}

/// Which plans the list shows. Every plan status belongs to exactly one filter but `All`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanFilter {
    #[default]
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
    pub const ALL: [Self; 6] = [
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
}

/// A filter chip with its count.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterChipView {
    pub filter: PlanFilter,
    pub label: String,
    /// How many plans the filter would show, across every plan, not just the loaded pages.
    pub count: u32,
    pub selected: bool,
}

/// The plans list, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct PlansView {
    /// Newest first, already filtered: the pages loaded so far.
    pub rows: Vec<PlanRowView>,
    pub filters: Vec<FilterChipView>,
    pub filter: PlanFilter,
    /// Every project, by name: the project filter's choices. Empty until some are loaded.
    pub projects: Vec<ProjectRefView>,
    /// The project the list is limited to, when it is.
    pub project_filter: Option<ProjectRefView>,
    /// Every plan the daemon holds, whatever the filter.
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
}

/// What the offline cache keeps of the list: its first page, the counts and the filter they are
/// for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlansSnapshot {
    pub filter: PlanFilter,
    #[serde(default)]
    pub project: Option<ProjectId>,
    pub rows: Vec<PlanSnapshot>,
    pub counts: Vec<(WorkStatus, u32)>,
}

/// One plan row, ready to draw.
pub(crate) fn plan_row(r: &PlanSnapshot, catalog: &Catalog) -> PlanRowView {
    let (done, total) = (done(r), r.tasks.len());
    let (progress_label, progress) = progress(done, total);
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
        project: r
            .plan
            .project_id
            .and_then(|id| catalog.project(id))
            .map(|p| ProjectRefView::of(&p.project)),
    }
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
            filter: PlanFilter::All,
            project: None,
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
        self.next = None;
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
                if project == self.project {
                    return Vec::new();
                }
                self.project = project;
                self.next = None;
                self.load_first_page()
            }
            Event::LoadMore => match &self.next {
                Some(after) if self.online && !self.loading && !self.loading_more => {
                    self.loading_more = true;
                    vec![Effect::LoadPlans {
                        filter: self.filter,
                        project_id: self.project,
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
                        None => row.tasks.push((task_id, status)),
                    }
                }
                Vec::new()
            }
        }
    }

    /// Every plan the daemon holds, whatever the filter: the Plans tab's count. From the cache
    /// until the first load.
    pub(crate) fn total(&self) -> u32 {
        PlanFilter::All.count(&self.counts)
    }

    /// The last load's failure, until one succeeds.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The list without a catalog: no project badges.
    #[must_use]
    pub fn view(&self) -> PlansView {
        self.view_in(&Catalog::default())
    }

    #[must_use]
    pub fn view_in(&self, catalog: &Catalog) -> PlansView {
        // The daemon filters; filtering here too covers rows kept across a filter change until
        // its first page arrives, and a filter changed offline.
        let rows: Vec<PlanRowView> = self
            .rows
            .iter()
            .filter(|r| self.filter.matches(r.plan.status))
            .filter(|r| self.project.is_none_or(|p| r.plan.project_id == Some(p)))
            .map(|r| plan_row(r, catalog))
            .collect();
        let total = PlanFilter::All.count(&self.counts);
        let empty_message = rows.is_empty().then(|| {
            if self.loading {
                "Loading plans…".to_owned()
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
            rows,
            filter: self.filter,
            projects: catalog
                .projects()
                .iter()
                .map(|p| ProjectRefView::of(&p.project))
                .collect(),
            project_filter: self
                .project
                .and_then(|id| catalog.project(id))
                .map(|p| ProjectRefView::of(&p.project)),
            total,
            loading: self.loading,
            has_more,
            can_load_more: has_more && self.online && !self.loading && !self.loading_more,
            loading_more: self.loading_more,
            stale: !self.online,
            empty_message,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::Page;
    use ot_client::domain::UnixMillis;

    use super::*;
    use crate::testing::plan;

    fn snap(title: &str, status: WorkStatus, created: i64, tasks: &[WorkStatus]) -> PlanSnapshot {
        PlanSnapshot {
            plan: plan(title, status, created),
            tasks: tasks.iter().map(|s| (TaskId::new_v7(), *s)).collect(),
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
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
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
        assert_eq!(chips[0], (PlanFilter::All, 3));
        assert_eq!(chips[4], (PlanFilter::Completed, 1));
        assert!(view.filters[4].selected);
        assert_eq!(screen.update(Event::SetFilter(PlanFilter::Completed)), []);
    }

    #[test]
    fn refresh_goes_back_to_page_one_and_drops_the_pages_after() {
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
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
        assert_eq!(chips, [14, 7, 5, 0, 0, 2]);
        assert_eq!(view.total, 14);
    }

    #[test]
    fn every_status_has_exactly_one_filter() {
        for status in WorkStatus::ALL {
            let n = PlanFilter::ALL
                .into_iter()
                .filter(|f| *f != PlanFilter::All && f.matches(status))
                .count();
            assert_eq!(n, 1, "{status}");
        }
        assert_eq!(PlanFilter::All.statuses(), None);
    }

    #[test]
    fn a_status_event_moves_progress() {
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
        screen.set_online(true);
        let cached = vec![snap("cached", WorkStatus::Pending, 1, &[])];
        screen.restore(PlansSnapshot {
            filter: PlanFilter::Pending,
            project: None,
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
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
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
        let mut screen = PlansScreen::new();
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
}
