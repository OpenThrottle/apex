//! Task detail: one task of a plan, with every field, and the tasks before and after it in run
//! order.
//!
//! It has no state of its own: the view is read from the plan's [`PlanDetailScreen`], which loads
//! the plan's tasks, follows their status events and is kept in the offline cache. Opening a task
//! therefore loads its plan (when that is not already on hand), and the task stays live and
//! readable offline exactly as the plan detail does.

use ot_client::domain::{Task, TaskId, WorkStatus, requirement_text};

use crate::common::{Tone, work_label};
use crate::detail::PlanDetailScreen;

/// The task detail screen, ready to draw. Move along the plan with `Intent::StepTask`, which
/// resolves against the task on screen; `previous_task_id` / `next_task_id` name where it lands.
///
/// The main column draws the title, status, position, description and summary. The inspector
/// (OT plan 2472466d) draws the details: `category`, `assignee`, `wave`, `skill`, the parent
/// task, `requirements` and the created, updated and completed times.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskDetailView {
    pub plan_id: String,
    pub task_id: String,
    /// The plan the task belongs to, for a breadcrumb.
    pub plan_title: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    /// e.g. "Task 2 of 5"; empty until the task is found.
    pub position: String,
    /// The description as written, for copying and editing.
    pub description: Option<String>,
    /// The description parsed as Markdown, for display. `None` when there is nothing to show.
    pub description_doc: Option<ot_markdown::Document>,
    /// The references in the plan's descriptions that name a plan or a task (the plan screen's).
    pub references: Vec<crate::detail::ReferenceView>,
    /// What the work came to, once there is something to say.
    pub summary: Option<String>,
    pub category: Option<String>,
    pub assignee: Option<String>,
    /// Concurrency layer, when the plan has one.
    pub wave: Option<i64>,
    /// The skill the task is run with.
    pub skill: Option<String>,
    /// What must be true for the task to count as done.
    pub requirements: Vec<String>,
    /// The task this one was split from or hooks onto, in the same plan.
    pub parent_task_id: Option<String>,
    pub parent_task_title: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub completed_at_ms: Option<i64>,
    /// The task before this one in run order, wrapping from the first to the last. `None` when the
    /// plan has fewer than two tasks.
    pub previous_task_id: Option<String>,
    /// The task after this one in run order, wrapping from the last to the first. `None` when the
    /// plan has fewer than two tasks.
    pub next_task_id: Option<String>,
    pub loading: bool,
    /// From the offline cache, or the daemon is unreachable.
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// Whether the inspector is shown (`Intent::ToggleInspector`); the app sets it.
    pub inspector_open: bool,
    /// The plan chat dock at the foot of the main column; the app sets it.
    pub dock: crate::dock::DockView,
}

/// The view of `task_id` as the plan's detail screen knows it.
#[must_use]
pub fn view(detail: &PlanDetailScreen, task_id: TaskId) -> TaskDetailView {
    let tasks = detail.tasks();
    let index = tasks.iter().position(|t| t.id == task_id);
    let task = index.map(|i| &tasks[i]);
    let plan = detail.plan();
    let loading = detail.is_loading();

    let banner = if detail.is_not_found() {
        Some("That plan no longer exists".to_owned())
    } else if let Some(error) = detail.error() {
        Some(error.to_owned())
    } else if task.is_none() && plan.is_some() && !loading {
        Some("That task no longer exists".to_owned())
    } else {
        None
    };
    let step = |direction| {
        index
            .and_then(|i| neighbour(tasks, i, direction))
            .map(|t| t.id.to_string())
    };
    let parent = task
        .and_then(|t| t.parent_task_id)
        .map(|id| (id, tasks.iter().find(|t| t.id == id)));

    TaskDetailView {
        plan_id: detail.plan_id().to_string(),
        task_id: task_id.to_string(),
        plan_title: plan.map_or_else(|| "Plan".to_owned(), |p| p.title.clone()),
        title: match task {
            Some(t) => t.title.clone(),
            None if loading => "Loading…".to_owned(),
            None => "Task".to_owned(),
        },
        status_label: task.map_or_else(String::new, |t| work_label(t.status).to_owned()),
        tone: task.map_or(Tone::Neutral, |t| Tone::of_work(t.status)),
        is_active: task.is_some_and(|t| t.status == WorkStatus::InProgress),
        position: index.map_or_else(String::new, |i| {
            format!("Task {} of {}", i + 1, tasks.len())
        }),
        description: task.and_then(|t| t.description.clone()),
        description_doc: index.and_then(|i| detail.task_description_doc(i)).cloned(),
        references: detail.reference_views(),
        summary: task.and_then(|t| t.summary.clone()),
        category: task.and_then(|t| t.category.clone()),
        assignee: task.and_then(|t| t.assignee.clone()),
        wave: task.and_then(|t| t.wave),
        skill: task.and_then(|t| t.skill_slug.clone()),
        requirements: task.map_or_else(Vec::new, requirements),
        parent_task_id: parent.map(|(id, _)| id.to_string()),
        parent_task_title: parent.and_then(|(_, t)| t).map(|t| t.title.clone()),
        created_at_ms: task.map_or(0, |t| t.created_at.0),
        updated_at_ms: task.map_or(0, |t| t.updated_at.0),
        completed_at_ms: task.and_then(|t| t.completed_at).map(|t| t.0),
        previous_task_id: step(StepDirection::Previous),
        next_task_id: step(StepDirection::Next),
        loading,
        stale: detail.is_stale(),
        banner_tone: if banner.is_some() {
            Tone::Danger
        } else {
            Tone::Neutral
        },
        banner,
        inspector_open: false,
        dock: crate::dock::DockView::default(),
    }
}

/// Which way `Intent::StepTask` moves along the plan's tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepDirection {
    Previous,
    Next,
}

/// The task one step from `tasks[index]` in run order, wrapping at both ends. `None` when there is
/// nowhere else to go: fewer than two tasks, or `index` out of range.
#[must_use]
pub(crate) fn neighbour(tasks: &[Task], index: usize, direction: StepDirection) -> Option<&Task> {
    let len = tasks.len();
    if len < 2 || index >= len {
        return None;
    }
    let to = match direction {
        StepDirection::Next => (index + 1) % len,
        StepDirection::Previous => (index + len - 1) % len,
    };
    tasks.get(to)
}

fn requirements(task: &Task) -> Vec<String> {
    task.requirements
        .iter()
        .map(|r| requirement_text(r).into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{PlanId, UnixMillis};
    use serde_json::json;

    use super::*;
    use crate::detail::Event;
    use crate::testing::{plan, task};

    fn loaded(tasks: Vec<Task>, plan_id: PlanId) -> PlanDetailScreen {
        let mut p = plan("Spikes", WorkStatus::InProgress, 5);
        p.id = plan_id;
        let mut screen = PlanDetailScreen::new(plan_id);
        screen.set_online(true);
        screen.update(Event::Opened);
        screen.update(Event::Loaded {
            plan_id,
            plan: Some(p),
            tasks,
            runs: Vec::new(),
        });
        screen
    }

    #[test]
    fn the_view_carries_every_field_and_its_neighbours() {
        let plan_id = PlanId::new_v7();
        let first = task(plan_id, 1, WorkStatus::Completed);
        let mut second = task(plan_id, 2, WorkStatus::InProgress);
        second.description = Some("Build it".to_owned());
        second.summary = Some("Half done".to_owned());
        second.category = Some("feature".to_owned());
        second.assignee = Some("visormatt".to_owned());
        second.wave = Some(2);
        second.skill_slug = Some("ot-loop".to_owned());
        second.requirements = vec![json!("tests pass")];
        second.parent_task_id = Some(first.id);
        second.completed_at = Some(UnixMillis(9));
        let third = task(plan_id, 3, WorkStatus::Pending);
        let screen = loaded(vec![first.clone(), second.clone(), third.clone()], plan_id);

        let shown = view(&screen, second.id);
        assert_eq!(shown.plan_title, "Spikes");
        assert_eq!(shown.title, "task 2");
        assert_eq!(shown.status_label, "Running");
        assert!(shown.is_active);
        assert_eq!(shown.tone, Tone::Active);
        assert_eq!(shown.position, "Task 2 of 3");
        assert_eq!(shown.description.as_deref(), Some("Build it"));
        assert!(
            shown.description_doc.is_some(),
            "the description arrives parsed"
        );
        assert_eq!(shown.summary.as_deref(), Some("Half done"));
        assert_eq!(shown.category.as_deref(), Some("feature"));
        assert_eq!(shown.assignee.as_deref(), Some("visormatt"));
        assert_eq!(shown.wave, Some(2));
        assert_eq!(shown.skill.as_deref(), Some("ot-loop"));
        assert_eq!(shown.requirements, ["tests pass"]);
        assert_eq!(shown.parent_task_id, Some(first.id.to_string()));
        assert_eq!(shown.parent_task_title.as_deref(), Some("task 1"));
        assert_eq!(shown.completed_at_ms, Some(9));
        assert_eq!(shown.previous_task_id, Some(first.id.to_string()));
        assert_eq!(shown.next_task_id, Some(third.id.to_string()));
        assert_eq!(shown.banner, None);
        assert!(!shown.stale);

        let ends = (view(&screen, first.id), view(&screen, third.id));
        assert_eq!(
            ends.0.previous_task_id,
            Some(third.id.to_string()),
            "the first's previous wraps to the last"
        );
        assert_eq!(
            ends.1.next_task_id,
            Some(first.id.to_string()),
            "the last's next wraps to the first"
        );

        let alone = loaded(vec![first.clone()], plan_id);
        let shown = view(&alone, first.id);
        assert_eq!(
            (shown.previous_task_id, shown.next_task_id),
            (None, None),
            "a single task has nowhere to step"
        );
    }

    #[test]
    fn a_task_the_plan_does_not_have_says_so_once_loaded() {
        let plan_id = PlanId::new_v7();
        let mut screen = PlanDetailScreen::new(plan_id);
        screen.set_online(true);
        screen.update(Event::Opened);
        let missing = TaskId::new_v7();
        let pending = view(&screen, missing);
        assert_eq!(pending.title, "Loading…");
        assert_eq!(pending.banner, None, "not missing while it loads");

        let screen = loaded(vec![task(plan_id, 1, WorkStatus::Pending)], plan_id);
        let gone = view(&screen, missing);
        assert_eq!(gone.title, "Task");
        assert_eq!(gone.banner.as_deref(), Some("That task no longer exists"));
        assert_eq!(gone.banner_tone, Tone::Danger);
        assert_eq!(gone.position, "");
    }

    #[test]
    fn a_status_event_moves_the_task_and_offline_marks_it_stale() {
        let plan_id = PlanId::new_v7();
        let t = task(plan_id, 1, WorkStatus::Pending);
        let mut screen = loaded(vec![t.clone()], plan_id);
        screen.update(Event::TaskStatus {
            plan_id,
            task_id: t.id,
            status: WorkStatus::Completed,
        });
        assert_eq!(view(&screen, t.id).status_label, "Done");
        screen.set_online(false);
        let offline = view(&screen, t.id);
        assert!(offline.stale);
        assert_eq!(offline.title, "task 1", "the last known state stays");
    }
}
