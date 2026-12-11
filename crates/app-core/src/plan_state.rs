//! What a plan is doing right now, derived from its status, its tasks and its newest run: the
//! state note a list row shows ("Task 4 of 9 · title", "Stalled on task 3"), and the group the
//! row sits under (Needs you, Running, Up next, Completed). Derived here, from data the daemon
//! already sends: there is no "needs attention" status. Pure, so the plans list and the sidebar
//! share it.

use ot_client::domain::{PlanLatestRun, RunStatus, WorkStatus};

use crate::Intent;
use crate::common::{Tone, work_label};
use crate::plans::PlanSnapshot;

/// The group of the plans list a plan sits under, in the order the groups are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PlanGroup {
    /// The plan is blocked, its newest run went stale or failed, or a task waits for review: a
    /// person has to look.
    NeedsYou,
    Running,
    /// Not started: pending, queued or in the backlog.
    UpNext,
    /// Ended: completed, canceled, skipped or promoted.
    Completed,
}

impl PlanGroup {
    pub const ALL: [Self; 4] = [Self::NeedsYou, Self::Running, Self::UpNext, Self::Completed];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::UpNext => "Up next",
            Self::Completed => "Completed",
        }
    }
}

/// What a plan is doing, finer than its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanStateKind {
    Running,
    /// The plan is blocked.
    Blocked,
    /// The newest run went stale (lost contact with the agent). With a task in progress the plan
    /// is "stalled" on it.
    Stalled,
    /// The newest run failed.
    Failed,
    /// A task's work waits for the reviewer.
    InReview,
    /// Pending, queued or in the backlog.
    UpNext,
    Done,
    /// Canceled, skipped or promoted.
    Closed,
}

impl PlanStateKind {
    /// A plan worth a place in a short list of what is live right now: running, blocked, in review or out of
    /// contact (not failed: that run is over).
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(
            self,
            Self::Running | Self::Blocked | Self::Stalled | Self::InReview
        )
    }
}

/// A plan's derived state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanState {
    pub group: PlanGroup,
    pub kind: PlanStateKind,
    /// The tone of the note and the row's status dot.
    pub tone: Tone,
    /// One line: "Task 4 of 9 · title", "Stalled on task 3", "Blocked on task 2", "Run failed",
    /// "Queued". Empty for a plan that ended.
    pub note: String,
    /// The 1-based position of the task the note is about, when it names one.
    pub task_position: Option<u32>,
    /// That task's title, when known.
    pub task_title: Option<String>,
}

/// Which inline action a list row carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanRowActionKind {
    /// Start the run the detail screen's Run plan button would start.
    Resume,
    /// Go to the plan.
    Open,
}

/// The inline action on a plans-list row: its label, what it does, and why it is off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanRowActionView {
    pub kind: PlanRowActionKind,
    pub label: String,
    /// Why it cannot be used now; `None` when it can. The row sets it when the daemon is
    /// unreachable; the rest of Run plan's reasons (no tasks, an unusable driver) show on the plan
    /// the action opens, since the list does not hold that data.
    pub disabled_reason: Option<String>,
}

impl PlanRowActionView {
    /// The intent a click sends for the plan `plan_id`.
    #[must_use]
    pub fn intent(&self, plan_id: &str) -> Intent {
        let plan_id = plan_id.to_owned();
        match self.kind {
            PlanRowActionKind::Resume => Intent::ResumePlan { plan_id },
            PlanRowActionKind::Open => Intent::OpenPlan { plan_id },
        }
    }
}

/// The inline action a row gets: only a plan that needs you has one. A stalled or failed run is
/// resumed (the plan's remaining tasks run again); a blocked plan is opened, since a person has to
/// unblock it first. Every other plan has none: its whole row opens it.
#[must_use]
pub fn row_action(state: &PlanState) -> Option<PlanRowActionView> {
    let (kind, label) = match state.kind {
        PlanStateKind::Stalled | PlanStateKind::Failed => (PlanRowActionKind::Resume, "Resume"),
        PlanStateKind::Blocked => (PlanRowActionKind::Open, "Open"),
        PlanStateKind::InReview => (PlanRowActionKind::Open, "Review"),
        _ => return None,
    };
    Some(PlanRowActionView {
        kind,
        label: label.to_owned(),
        disabled_reason: None,
    })
}

/// The index of the first task in `status`.
fn first_in(row: &PlanSnapshot, status: WorkStatus) -> Option<usize> {
    row.tasks.iter().position(|(_, s)| *s == status)
}

fn title_of(row: &PlanSnapshot, index: usize) -> Option<String> {
    row.task_titles
        .get(index)
        .filter(|t| !t.is_empty())
        .cloned()
}

fn at(row: &PlanSnapshot, index: Option<usize>) -> (Option<u32>, Option<String>) {
    (
        index.map(|i| i as u32 + 1),
        index.and_then(|i| title_of(row, i)),
    )
}

/// Derive the state of `row`.
///
/// A plan that ended is `Done` or `Closed`, whatever its last run did. Otherwise a blocked plan
/// needs you (and names the blocked task); then the newest run decides: `STALE` is lost contact
/// (stalled on the task in progress), `FAILED` a failed run; then a task in review needs you; then an `IN_PROGRESS` plan is
/// running (on its task in progress, else the first task not resolved); the rest are up next.
#[must_use]
pub fn plan_state(row: &PlanSnapshot) -> PlanState {
    let status = row.plan.status;
    let run: Option<RunStatus> = row.latest_run.as_ref().map(|r: &PlanLatestRun| r.status);
    let state = |group, kind, tone, note: String, (task_position, task_title)| PlanState {
        group,
        kind,
        tone,
        note,
        task_position,
        task_title,
    };
    match status {
        WorkStatus::Completed => {
            return state(
                PlanGroup::Completed,
                PlanStateKind::Done,
                Tone::Success,
                String::new(),
                (None, None),
            );
        }
        WorkStatus::Canceled | WorkStatus::Skipped | WorkStatus::Promoted => {
            return state(
                PlanGroup::Completed,
                PlanStateKind::Closed,
                Tone::of_work(status),
                String::new(),
                (None, None),
            );
        }
        _ => {}
    }
    let in_progress = first_in(row, WorkStatus::InProgress);
    if status == WorkStatus::Blocked {
        let blocked = first_in(row, WorkStatus::Blocked);
        let task = at(row, blocked);
        let note = task
            .0
            .map_or_else(|| "Blocked".to_owned(), |n| format!("Blocked on task {n}"));
        return state(
            PlanGroup::NeedsYou,
            PlanStateKind::Blocked,
            Tone::Warning,
            note,
            task,
        );
    }
    match run {
        Some(RunStatus::Stale) => {
            let task = at(row, in_progress);
            let (kind, note) = task.0.map_or_else(
                || (PlanStateKind::Stalled, "Lost contact".to_owned()),
                |n| (PlanStateKind::Stalled, format!("Stalled on task {n}")),
            );
            return state(PlanGroup::NeedsYou, kind, Tone::Warning, note, task);
        }
        Some(RunStatus::Failed) => {
            let task = at(row, in_progress);
            let note = task.0.map_or_else(
                || "Run failed".to_owned(),
                |n| format!("Run failed on task {n}"),
            );
            return state(
                PlanGroup::NeedsYou,
                PlanStateKind::Failed,
                Tone::Danger,
                note,
                task,
            );
        }
        _ => {}
    }
    let in_review = row
        .tasks
        .iter()
        .position(|(id, s)| !s.is_resolved() && row.in_review.contains(id));
    if let Some(index) = in_review {
        return state(
            PlanGroup::NeedsYou,
            PlanStateKind::InReview,
            Tone::Warning,
            format!("Review task {}", index + 1),
            at(row, Some(index)),
        );
    }
    if status == WorkStatus::InProgress {
        let index = in_progress.or_else(|| row.tasks.iter().position(|(_, s)| !s.is_resolved()));
        let task = at(row, index);
        let total = row.tasks.len();
        let note = match (task.0, &task.1) {
            (Some(n), Some(title)) => format!("Task {n} of {total} · {title}"),
            (Some(n), None) => format!("Task {n} of {total}"),
            (None, _) => "Running".to_owned(),
        };
        return state(
            PlanGroup::Running,
            PlanStateKind::Running,
            Tone::Active,
            note,
            task,
        );
    }
    state(
        PlanGroup::UpNext,
        PlanStateKind::UpNext,
        Tone::Neutral,
        work_label(status).to_owned(),
        (None, None),
    )
}

#[cfg(test)]
mod tests {
    use ot_client::domain::TaskId;

    use super::*;
    use crate::testing::plan;

    fn row(
        status: WorkStatus,
        run: Option<RunStatus>,
        tasks: &[(WorkStatus, &str)],
    ) -> PlanSnapshot {
        PlanSnapshot {
            plan: plan("p", status, 1),
            tasks: tasks.iter().map(|(s, _)| (TaskId::new_v7(), *s)).collect(),
            task_titles: tasks.iter().map(|(_, t)| (*t).to_owned()).collect(),
            in_review: Vec::new(),
            latest_run: run.map(|status| PlanLatestRun {
                status,
                branch: Some("plan/x".to_owned()),
            }),
        }
    }

    use WorkStatus as W;

    fn tasks() -> Vec<(WorkStatus, &'static str)> {
        vec![
            (W::Completed, "one"),
            (W::Completed, "two"),
            (W::InProgress, "three"),
            (W::Pending, "four"),
        ]
    }

    #[test]
    fn a_running_plan_names_its_task() {
        let s = plan_state(&row(W::InProgress, Some(RunStatus::InProgress), &tasks()));
        assert_eq!(
            (s.group, s.kind),
            (PlanGroup::Running, PlanStateKind::Running)
        );
        assert_eq!(s.note, "Task 3 of 4 · three");
        assert_eq!(
            (s.task_position, s.task_title.as_deref()),
            (Some(3), Some("three"))
        );
        assert_eq!(s.tone, Tone::Active);
        assert!(s.kind.is_live());
    }

    #[test]
    fn a_running_plan_between_tasks_names_the_next_open_one_or_none() {
        let between = [(W::Completed, "a"), (W::Pending, "b")];
        assert_eq!(
            plan_state(&row(W::InProgress, None, &between)).note,
            "Task 2 of 2 · b"
        );
        assert_eq!(plan_state(&row(W::InProgress, None, &[])).note, "Running");
        let mut untitled = row(W::InProgress, None, &between);
        untitled.task_titles.clear();
        assert_eq!(plan_state(&untitled).note, "Task 2 of 2");
    }

    #[test]
    fn a_blocked_plan_needs_you_and_names_the_blocked_task() {
        let blocked = [(W::Completed, "a"), (W::Blocked, "b")];
        let s = plan_state(&row(W::Blocked, None, &blocked));
        assert_eq!(
            (s.group, s.kind),
            (PlanGroup::NeedsYou, PlanStateKind::Blocked)
        );
        assert_eq!(s.note, "Blocked on task 2");
        assert_eq!(s.tone, Tone::Warning);
        assert_eq!(plan_state(&row(W::Blocked, None, &[])).note, "Blocked");
    }

    #[test]
    fn a_stale_run_is_stalled_on_the_task_in_progress() {
        let s = plan_state(&row(W::InProgress, Some(RunStatus::Stale), &tasks()));
        assert_eq!(
            (s.group, s.kind),
            (PlanGroup::NeedsYou, PlanStateKind::Stalled)
        );
        assert_eq!(s.note, "Stalled on task 3");
        assert!(s.kind.is_live());
        let idle = [(W::Completed, "a"), (W::Pending, "b")];
        assert_eq!(
            plan_state(&row(W::InProgress, Some(RunStatus::Stale), &idle)).note,
            "Lost contact"
        );
    }

    #[test]
    fn a_failed_run_needs_you_even_when_the_plan_was_put_back() {
        let s = plan_state(&row(W::Pending, Some(RunStatus::Failed), &tasks()));
        assert_eq!(
            (s.group, s.kind),
            (PlanGroup::NeedsYou, PlanStateKind::Failed)
        );
        assert_eq!(s.note, "Run failed on task 3");
        assert_eq!(s.tone, Tone::Danger);
        assert!(!s.kind.is_live());
    }

    #[test]
    fn blocked_beats_a_stale_run() {
        let s = plan_state(&row(W::Blocked, Some(RunStatus::Stale), &tasks()));
        assert_eq!(s.kind, PlanStateKind::Blocked);
    }

    #[test]
    fn a_plan_that_ended_is_never_waiting_on_you() {
        for run in [RunStatus::Stale, RunStatus::Failed] {
            let done = plan_state(&row(W::Completed, Some(run), &tasks()));
            assert_eq!(
                (done.group, done.kind),
                (PlanGroup::Completed, PlanStateKind::Done)
            );
            let closed = plan_state(&row(W::Canceled, Some(run), &tasks()));
            assert_eq!(
                (closed.group, closed.kind),
                (PlanGroup::Completed, PlanStateKind::Closed)
            );
        }
    }

    #[test]
    fn a_plan_not_started_is_up_next() {
        for (status, note) in [
            (W::Pending, "Pending"),
            (W::Queued, "Queued"),
            (W::Backlog, "Backlog"),
        ] {
            let s = plan_state(&row(status, Some(RunStatus::Completed), &tasks()));
            assert_eq!(
                (s.group, s.kind),
                (PlanGroup::UpNext, PlanStateKind::UpNext)
            );
            assert_eq!(s.note, note);
        }
    }

    #[test]
    fn a_task_in_review_needs_you_until_it_ends() {
        let mut row = row(W::InProgress, Some(RunStatus::InProgress), &tasks());
        row.in_review = vec![row.tasks[2].0];
        let state = plan_state(&row);
        assert_eq!(
            (state.group, state.kind, state.note.as_str()),
            (
                PlanGroup::NeedsYou,
                PlanStateKind::InReview,
                "Review task 3"
            )
        );
        assert_eq!(
            row_action(&state).map(|a| (a.kind, a.label)),
            Some((PlanRowActionKind::Open, "Review".to_owned()))
        );
        row.tasks[2].1 = W::Completed;
        assert_eq!(plan_state(&row).group, PlanGroup::Running);
    }

    #[test]
    fn groups_are_drawn_needs_you_first() {
        assert_eq!(
            PlanGroup::ALL.map(PlanGroup::label),
            ["Needs you", "Running", "Up next", "Completed"]
        );
        assert!(PlanGroup::NeedsYou < PlanGroup::Completed);
    }

    #[test]
    fn only_a_plan_that_needs_you_has_an_inline_action() {
        let action = |status, run| {
            let state = plan_state(&row(status, run, &tasks()));
            (state.group, row_action(&state))
        };
        let (group, stalled) = action(W::InProgress, Some(RunStatus::Stale));
        assert_eq!(group, PlanGroup::NeedsYou);
        assert_eq!(
            stalled.map(|a| (a.kind, a.label)),
            Some((PlanRowActionKind::Resume, "Resume".to_owned()))
        );
        let failed = action(W::Pending, Some(RunStatus::Failed)).1;
        assert_eq!(failed.map(|a| a.kind), Some(PlanRowActionKind::Resume));
        let blocked = action(W::Blocked, None).1;
        assert_eq!(
            blocked.map(|a| (a.kind, a.label)),
            Some((PlanRowActionKind::Open, "Open".to_owned()))
        );
        for (status, run) in [
            (W::InProgress, Some(RunStatus::InProgress)),
            (W::Pending, None),
            (W::Completed, Some(RunStatus::Failed)),
            (W::Canceled, None),
        ] {
            assert_eq!(action(status, run).1, None, "{status:?}");
        }
    }

    #[test]
    fn resume_sends_resume_plan_and_open_sends_open_plan() {
        let resume = row_action(&plan_state(&row(
            W::InProgress,
            Some(RunStatus::Stale),
            &tasks(),
        )));
        assert_eq!(
            resume.map(|a| a.intent("p1")),
            Some(Intent::ResumePlan {
                plan_id: "p1".into()
            })
        );
        let open = row_action(&plan_state(&row(W::Blocked, None, &tasks())));
        assert_eq!(
            open.map(|a| a.intent("p1")),
            Some(Intent::OpenPlan {
                plan_id: "p1".into()
            })
        );
    }
}
