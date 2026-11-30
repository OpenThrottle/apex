//! The plans list: plans newest first, each with its status and task progress, and a status
//! filter.

use ot_client::domain::{Plan, PlanId, TaskId, WorkStatus};
use serde::{Deserialize, Serialize};

use crate::client::ClientFailure;
use crate::common::{Tone, progress, work_label};
use crate::effect::Effect;

/// A plan with the statuses of its tasks: what the list needs to show progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSnapshot {
    pub plan: Plan,
    pub tasks: Vec<(TaskId, WorkStatus)>,
}

impl PlanSnapshot {
    fn done(&self) -> usize {
        self.tasks.iter().filter(|(_, s)| s.is_resolved()).count()
    }
}

/// Which plans the list shows. Every plan status belongs to exactly one filter but `All`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanFilter {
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
}

/// What can happen to the plans list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The screen came into view: show what is known, refresh it.
    Opened,
    Refresh,
    SetFilter(PlanFilter),
    Loaded(Vec<PlanSnapshot>),
    LoadFailed(ClientFailure),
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
}

/// A filter chip with its count.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterChipView {
    pub filter: PlanFilter,
    pub label: String,
    /// How many plans the filter would show.
    pub count: u32,
    pub selected: bool,
}

/// The plans list, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct PlansView {
    /// Newest first, already filtered.
    pub rows: Vec<PlanRowView>,
    pub filters: Vec<FilterChipView>,
    pub filter: PlanFilter,
    /// Plans before filtering.
    pub total: u32,
    pub loading: bool,
    /// The data is from the offline cache or the daemon is unreachable.
    pub stale: bool,
    /// Why there is nothing to show, when there is nothing.
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

#[derive(Debug)]
pub struct PlansScreen {
    rows: Vec<PlanSnapshot>,
    filter: PlanFilter,
    loading: bool,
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
            filter: PlanFilter::All,
            loading: false,
            from_cache: false,
            online: false,
            error: None,
        }
    }

    pub(crate) fn restore(&mut self, rows: Vec<PlanSnapshot>) {
        self.from_cache = !rows.is_empty();
        self.rows = rows;
        self.sort();
    }

    pub(crate) fn snapshot(&self) -> Vec<PlanSnapshot> {
        self.rows.clone()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
        }
    }

    fn sort(&mut self) {
        self.rows.sort_by(|a, b| {
            b.plan
                .created_at
                .cmp(&a.plan.created_at)
                .then_with(|| b.plan.id.cmp(&a.plan.id))
        });
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => {
                if self.online {
                    self.loading = true;
                    vec![Effect::LoadPlans]
                } else {
                    Vec::new()
                }
            }
            Event::SetFilter(filter) => {
                self.filter = filter;
                Vec::new()
            }
            Event::Loaded(rows) => {
                self.rows = rows;
                self.sort();
                self.loading = false;
                self.from_cache = false;
                self.error = None;
                vec![Effect::Persist]
            }
            Event::LoadFailed(failure) => {
                self.loading = false;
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

    #[must_use]
    pub fn view(&self) -> PlansView {
        let rows: Vec<PlanRowView> = self
            .rows
            .iter()
            .filter(|r| self.filter.matches(r.plan.status))
            .map(|r| {
                let (done, total) = (r.done(), r.tasks.len());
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
                }
            })
            .collect();
        let empty_message = rows.is_empty().then(|| {
            if self.loading && self.rows.is_empty() {
                "Loading plans…".to_owned()
            } else if self.rows.is_empty() {
                "No plans yet".to_owned()
            } else {
                format!("No {} plans", self.filter.label().to_lowercase())
            }
        });
        PlansView {
            filters: PlanFilter::ALL
                .into_iter()
                .map(|filter| FilterChipView {
                    filter,
                    label: filter.label().to_owned(),
                    count: self
                        .rows
                        .iter()
                        .filter(|r| filter.matches(r.plan.status))
                        .count() as u32,
                    selected: filter == self.filter,
                })
                .collect(),
            rows,
            filter: self.filter,
            total: self.rows.len() as u32,
            loading: self.loading,
            stale: self.from_cache || !self.online,
            empty_message,
            banner_tone: if self.error.is_some() {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::plan;

    fn snap(title: &str, status: WorkStatus, created: i64, tasks: &[WorkStatus]) -> PlanSnapshot {
        PlanSnapshot {
            plan: plan(title, status, created),
            tasks: tasks.iter().map(|s| (TaskId::new_v7(), *s)).collect(),
        }
    }

    fn loaded(screen: &mut PlansScreen) -> Vec<PlanSnapshot> {
        let rows = vec![
            snap("old", WorkStatus::Completed, 1, &[WorkStatus::Completed]),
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
        ];
        screen.set_online(true);
        screen.update(Event::Opened);
        screen.update(Event::Loaded(rows.clone()));
        rows
    }

    #[test]
    fn opening_loads_only_when_online() {
        let mut screen = PlansScreen::new();
        assert_eq!(screen.update(Event::Opened), []);
        screen.set_online(true);
        assert_eq!(screen.update(Event::Opened), [Effect::LoadPlans]);
        assert!(screen.view().loading);
    }

    #[test]
    fn plans_are_newest_first_with_progress() {
        let mut screen = PlansScreen::new();
        loaded(&mut screen);
        let view = screen.view();
        let titles: Vec<_> = view.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["new", "mid", "old"]);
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
    }

    #[test]
    fn the_filter_narrows_rows_and_counts_every_chip() {
        let mut screen = PlansScreen::new();
        loaded(&mut screen);
        screen.update(Event::SetFilter(PlanFilter::Completed));
        let view = screen.view();
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.total, 3);
        let counts: Vec<_> = view.filters.iter().map(|f| (f.filter, f.count)).collect();
        assert_eq!(counts[0], (PlanFilter::All, 3));
        assert_eq!(counts[4], (PlanFilter::Completed, 1));
        assert!(view.filters[4].selected);
        screen.update(Event::SetFilter(PlanFilter::Blocked));
        assert_eq!(
            screen.view().empty_message.as_deref(),
            Some("No blocked plans")
        );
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
    }

    #[test]
    fn a_status_event_moves_progress() {
        let mut screen = PlansScreen::new();
        let rows = loaded(&mut screen);
        let (plan_id, (task_id, _)) = (rows[1].plan.id, rows[1].tasks[1]);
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
        screen.restore(vec![snap("cached", WorkStatus::Pending, 1, &[])]);
        assert!(screen.view().stale, "cached data is stale even online");
        assert_eq!(screen.view().rows.len(), 1);
        screen.update(Event::Loaded(Vec::new()));
        assert!(!screen.view().stale);
        assert_eq!(screen.view().empty_message.as_deref(), Some("No plans yet"));
    }

    #[test]
    fn failures_show_unless_the_daemon_is_just_unreachable() {
        let mut screen = PlansScreen::new();
        screen.set_online(true);
        screen.update(Event::LoadFailed(ClientFailure::unreachable("gone")));
        assert_eq!(screen.view().banner, None);
        screen.update(Event::LoadFailed(ClientFailure::new(
            crate::client::FailureKind::Other,
            "boom",
        )));
        assert_eq!(screen.view().banner.as_deref(), Some("boom"));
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
    }
}
