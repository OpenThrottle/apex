//! Task detail: one task of a plan, with every field, and the tasks before and after it in run
//! order.
//!
//! It has no state of its own: the view is read from the plan's [`PlanDetailScreen`], which loads
//! the plan's tasks, follows their status events and is kept in the offline cache. Opening a task
//! therefore loads its plan (when that is not already on hand), and the task stays live and
//! readable offline exactly as the plan detail does.

use ot_client::domain::{RunStatus, Task, TaskId, WorkStatus, requirement_text};

use crate::Intent;
use crate::Tab;
use crate::common::{OFFLINE_REASON, Tone, progress, task_label, work_label};
use crate::detail::PlanDetailScreen;
use crate::plan_rail::plan_task_rail;
use crate::properties::PropertyRowView;
use crate::rail::RailView;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, RouteToolbarView, ToolbarActionView, ToolbarMenuView,
};
use crate::stepper::StepperView;
use crate::task_panel::{PanelNoticeView, TaskPanel, TaskPanelView};

/// The key that steps to the previous task. Left arrow does too (the screen's older binding).
pub const PREVIOUS_KEY: &str = "K";
/// The key that steps to the next task. Right arrow does too.
pub const NEXT_KEY: &str = "J";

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
    /// In progress in a run that lost contact.
    pub stalled: bool,
    /// The meta line under the title: category, then the wave and the tasks alongside it.
    pub meta: Vec<String>,
    /// "2 of 9 tasks done" and 0.0 to 1.0, for the rail's progress strip.
    pub progress_label: String,
    pub progress: f32,
    /// The plan's tasks in run order with this one selected (the shared task rail).
    pub rail: RailView,
    /// The rail is a sheet on a narrow window and this says whether it is showing.
    pub rail_open: bool,
    /// Where this task sits in the plan, with its neighbours and their keys.
    pub stepper: Option<StepperView>,
    /// What the Requirements card says when there are none.
    pub requirements_empty: String,
    /// The tasks of earlier waves, which this one builds on.
    pub builds_on: Vec<TaskRefView>,
    /// What the Builds on card says when it lists nothing.
    pub builds_on_empty: String,
    /// The Output / Summary / Messages panel.
    pub panel: TaskPanelView,
    /// The inspector's Properties rows.
    pub properties: Vec<PropertyRowView>,
    /// The inspector's Keys rows (previous, next, back).
    pub keys: Vec<PropertyRowView>,
}

/// A task named by another task's card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRefView {
    pub id: String,
    /// 1-based place in the plan.
    pub number: u32,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
}

/// The view of `task_id` as the plan's detail screen knows it.
#[must_use]
pub fn view(detail: &PlanDetailScreen, task_id: TaskId, panel: &TaskPanel) -> TaskDetailView {
    let tasks = detail.tasks();
    let index = tasks.iter().position(|t| t.id == task_id);
    let task = index.map(|i| &tasks[i]);
    let plan = detail.plan();
    let loading = detail.is_loading();

    let banner = if let Some(error) = panel.status_error() {
        Some(error.to_owned())
    } else if detail.is_not_found() {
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
    let latest = detail.latest_run_status();
    let in_review = task.is_some_and(|t| t.in_review() && !t.status.is_resolved());
    let stalled = !in_review && task.is_some_and(|t| is_stalled(t.status, latest));
    let done = tasks.iter().filter(|t| t.status.is_resolved()).count();
    let (progress_label, progress) = progress(done, tasks.len());
    let ids: Vec<String> = tasks.iter().map(|t| t.id.to_string()).collect();
    let stepper = index.and_then(|i| StepperView::around(&ids, i, PREVIOUS_KEY, NEXT_KEY));
    let wave = task.and_then(|t| t.wave);
    let mut meta: Vec<String> = Vec::new();
    meta.extend(
        task.and_then(|t| t.category.clone())
            .filter(|c| !c.is_empty()),
    );
    if let (Some(task), Some(wave)) = (task, wave) {
        let alongside: Vec<usize> = tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.wave == Some(wave) && t.id != task.id)
            .map(|(i, _)| i + 1)
            .collect();
        meta.push(wave_line(wave, &alongside));
    }
    let builds_on: Vec<TaskRefView> = match wave {
        Some(wave) => tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.wave.is_some_and(|w| w < wave))
            .map(|(i, t)| TaskRefView {
                id: t.id.to_string(),
                number: u32::try_from(i + 1).unwrap_or(u32::MAX),
                title: t.title.clone(),
                status_label: task_label(t.status, t.in_review()).0.to_owned(),
                tone: task_label(t.status, t.in_review()).1,
            })
            .collect(),
        None => Vec::new(),
    };
    let builds_on_empty = match wave {
        Some(_) => "Nothing runs before this task's wave.",
        None => "This plan does not group its tasks into waves.",
    }
    .to_owned();
    let rail_current = task_id.to_string();
    let rail = plan_task_rail(tasks, Some(&rail_current), latest);
    let stale = detail.is_stale();
    let status_text = task.map(|t| status_text(t, stalled));
    let mut properties: Vec<PropertyRowView> = Vec::new();
    if let (Some(task), Some(text)) = (task, &status_text) {
        let tone = if stalled {
            Tone::Warning
        } else {
            task_label(task.status, in_review).1
        };
        properties.push(PropertyRowView::new("Status", text.clone()).with_tone(tone));
        properties.push(PropertyRowView::or_none(
            "Category",
            task.category.as_deref(),
        ));
        properties.push(match task.wave {
            Some(w) => PropertyRowView::new("Wave", w.to_string()),
            None => PropertyRowView::none("Wave"),
        });
        properties.push(PropertyRowView::or_none(
            "Assignee",
            task.assignee.as_deref(),
        ));
        properties.push(PropertyRowView::or_none(
            "Skill",
            task.skill_slug.as_deref(),
        ));
        properties.push(PropertyRowView::at("Created", task.created_at.0));
        properties.push(PropertyRowView::at("Updated", task.updated_at.0));
        if let Some(done_at) = task.completed_at {
            properties.push(PropertyRowView::at("Completed", done_at.0));
        }
        if let Some((parent_id, parent_task)) = parent {
            let label = parent_task.map_or_else(
                || "Another task".to_owned(),
                |t| {
                    let n = tasks.iter().position(|x| x.id == t.id).map_or(0, |i| i + 1);
                    format!("{n} · {}", t.title)
                },
            );
            properties.push(PropertyRowView::new("Split from", label).with_link(
                Intent::OpenTask {
                    plan_id: detail.plan_id().to_string(),
                    task_id: parent_id.to_string(),
                },
            ));
        }
    }
    let mut keys = stepper
        .as_ref()
        .map_or_else(Vec::new, |s| s.key_rows("task"));
    keys.push(PropertyRowView::shortcut("Back to the plan", "Esc"));
    let notice = task.map(|t| empty_output_notice(t.status, stalled, task_id, stale));
    let panel_view = panel.view(task.and_then(|t| t.summary.as_deref()), notice);

    TaskDetailView {
        plan_id: detail.plan_id().to_string(),
        task_id: task_id.to_string(),
        plan_title: plan.map_or_else(|| "Plan".to_owned(), |p| p.title.clone()),
        title: match task {
            Some(t) => t.title.clone(),
            None if loading => "Loading…".to_owned(),
            None => "Task".to_owned(),
        },
        status_label: status_text.clone().unwrap_or_default(),
        tone: if stalled {
            Tone::Warning
        } else {
            task.map_or(Tone::Neutral, |t| task_label(t.status, in_review).1)
        },
        is_active: !in_review && task.is_some_and(|t| t.status == WorkStatus::InProgress),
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
        stalled,
        meta,
        progress_label,
        progress,
        rail,
        rail_open: panel.rail_open(),
        stepper,
        requirements_empty: "None recorded. Requirements are the checks the agent has to meet \
            before it marks this task done."
            .to_owned(),
        builds_on,
        builds_on_empty,
        panel: panel_view,
        properties,
        keys,
    }
}

/// A task in progress while the plan's newest run lost contact.
const fn is_stalled(status: WorkStatus, latest: Option<RunStatus>) -> bool {
    matches!(status, WorkStatus::InProgress) && matches!(latest, Some(RunStatus::Stale))
}

/// "Running, stalled" for a stalled task, else the status's label.
fn status_text(task: &Task, stalled: bool) -> String {
    if stalled {
        "Running, stalled".to_owned()
    } else {
        task_label(task.status, task.in_review()).0.to_owned()
    }
}

/// "Wave 3, alongside tasks 4 to 7"; a task alone in its wave reads "Wave 3".
#[must_use]
pub fn wave_line(wave: i64, alongside: &[usize]) -> String {
    if alongside.is_empty() {
        return format!("Wave {wave}");
    }
    let noun = if alongside.len() == 1 {
        "task"
    } else {
        "tasks"
    };
    format!("Wave {wave}, alongside {noun} {}", number_list(alongside))
}

/// `[4, 5, 6, 7]` as "4 to 7"; runs of one or two stay listed: `[2, 5, 6]` is "2, 5 and 6".
fn number_list(numbers: &[usize]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut at = 0;
    while at < numbers.len() {
        let mut end = at;
        while end + 1 < numbers.len() && numbers[end + 1] == numbers[end] + 1 {
            end += 1;
        }
        if end - at >= 2 {
            parts.push(format!("{} to {}", numbers[at], numbers[end]));
        } else {
            parts.extend(numbers[at..=end].iter().map(ToString::to_string));
        }
        at = end + 1;
    }
    match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// The statuses a task can be moved to by hand, in menu order. The daemon's `task.update` takes
/// any status and has no transition rules, so this is the standard set rather than a filter of
/// what is legal; `Backlog`, `Queued` and `Promoted` are states other flows put a task in.
const MENU_STATUSES: [WorkStatus; 6] = [
    WorkStatus::Pending,
    WorkStatus::InProgress,
    WorkStatus::Blocked,
    WorkStatus::Completed,
    WorkStatus::Skipped,
    WorkStatus::Canceled,
];

/// What the status menu offers for a task now at `current`: the standard set without it.
#[must_use]
pub fn status_choices(current: WorkStatus) -> Vec<WorkStatus> {
    MENU_STATUSES
        .into_iter()
        .filter(|s| *s != current)
        .collect()
}

/// What the Output tab says while a task has none.
fn empty_output_notice(
    status: WorkStatus,
    stalled: bool,
    task_id: TaskId,
    offline: bool,
) -> PanelNoticeView {
    if offline {
        return PanelNoticeView {
            title: "Output is not available offline".to_owned(),
            message: "Reconnect to the daemon to read this task's output.".to_owned(),
            tone: Tone::Warning,
            action: None,
        };
    }
    if stalled {
        let action = ToolbarActionView::new(
            "Set back to pending",
            Intent::SetTaskStatus {
                task_id: task_id.to_string(),
                status: WorkStatus::Pending.as_str().to_owned(),
            },
        );
        PanelNoticeView {
            title: "No output yet, and the run has gone quiet".to_owned(),
            message: "This task was marked running, but the run lost contact before it wrote \
                anything. Output appears here live once a run picks the task up."
                .to_owned(),
            tone: Tone::Warning,
            action: Some(action),
        }
    } else if status == WorkStatus::InProgress {
        PanelNoticeView {
            title: "Waiting for output".to_owned(),
            message: "The task is running and has not written anything yet.".to_owned(),
            tone: Tone::Active,
            action: None,
        }
    } else {
        PanelNoticeView {
            title: "No output yet".to_owned(),
            message: "Output appears here once a run works on this task.".to_owned(),
            tone: Tone::Neutral,
            action: None,
        }
    }
}

/// The task screen's title-bar toolbar: Plans / the plan / Task N, the N of M stepper, Copy id and
/// the status menu. There is no "Run from this task": `run.start` takes no task to begin at.
#[must_use]
pub fn toolbar(detail: &PlanDetailScreen, task_id: TaskId) -> RouteToolbarView {
    let tasks = detail.tasks();
    let index = tasks.iter().position(|t| t.id == task_id);
    let task = index.map(|i| &tasks[i]);
    let plan_id = detail.plan_id().to_string();
    let ids: Vec<String> = tasks.iter().map(|t| t.id.to_string()).collect();
    let stepper = index
        .and_then(|i| StepperView::around(&ids, i, PREVIOUS_KEY, NEXT_KEY))
        .map(|s| s.toolbar("task", |direction| Intent::StepTask { direction }));
    let stalled =
        task.is_some_and(|t| !t.in_review() && is_stalled(t.status, detail.latest_run_status()));
    let offline = detail.is_stale();
    let menus = task
        .map(|t| {
            let reason = if offline {
                Some(OFFLINE_REASON.to_owned())
            } else if t.status == WorkStatus::Promoted {
                Some("A promoted task lives on as a plan".to_owned())
            } else {
                None
            };
            ToolbarMenuView {
                label: status_text(t, stalled),
                tone: if stalled {
                    Tone::Warning
                } else {
                    task_label(t.status, t.in_review()).1
                },
                disabled_reason: reason,
                entries: status_choices(t.status)
                    .into_iter()
                    .map(|status| {
                        ToolbarActionView::new(
                            work_label(status),
                            Intent::SetTaskStatus {
                                task_id: task_id.to_string(),
                                status: status.as_str().to_owned(),
                            },
                        )
                    })
                    .collect(),
            }
        })
        .into_iter()
        .collect();
    RouteToolbarView {
        breadcrumb: Some(BreadcrumbView::new(
            vec![
                CrumbView::new("Plans", Intent::OpenTab { tab: Tab::Plans }),
                CrumbView::new(
                    detail.title(),
                    Intent::OpenPlan {
                        plan_id: plan_id.clone(),
                    },
                ),
            ],
            index.map_or_else(|| "Task".to_owned(), |i| format!("Task {}", i + 1)),
        )),
        stepper,
        secondary: vec![ToolbarActionView::new(
            "Copy id",
            Intent::CopyText {
                text: task_id.to_string(),
                label: "task id".to_owned(),
            },
        )],
        menus,
        ..RouteToolbarView::default()
    }
}

pub use crate::stepper::StepDirection;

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
    use ot_client::domain::{PlanId, RunStatus, UnixMillis};
    use serde_json::json;

    use super::*;
    use crate::detail::Event;
    use crate::testing::{plan, run, task};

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

        let shown = view(&screen, second.id, &TaskPanel::default());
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

        let ends = (
            view(&screen, first.id, &TaskPanel::default()),
            view(&screen, third.id, &TaskPanel::default()),
        );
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
        let shown = view(&alone, first.id, &TaskPanel::default());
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
        let pending = view(&screen, missing, &TaskPanel::default());
        assert_eq!(pending.title, "Loading…");
        assert_eq!(pending.banner, None, "not missing while it loads");

        let screen = loaded(vec![task(plan_id, 1, WorkStatus::Pending)], plan_id);
        let gone = view(&screen, missing, &TaskPanel::default());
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
        assert_eq!(
            view(&screen, t.id, &TaskPanel::default()).status_label,
            "Done"
        );
        screen.set_online(false);
        let offline = view(&screen, t.id, &TaskPanel::default());
        assert!(offline.stale);
        assert_eq!(offline.title, "task 1", "the last known state stays");
    }

    #[test]
    fn the_wave_line_names_the_tasks_alongside_in_runs() {
        assert_eq!(wave_line(3, &[]), "Wave 3");
        assert_eq!(wave_line(3, &[4]), "Wave 3, alongside task 4");
        assert_eq!(
            wave_line(3, &[4, 5, 6, 7]),
            "Wave 3, alongside tasks 4 to 7"
        );
        assert_eq!(
            wave_line(1, &[2, 5, 6]),
            "Wave 1, alongside tasks 2, 5 and 6"
        );
        assert_eq!(
            wave_line(1, &[1, 2, 3, 6, 8]),
            "Wave 1, alongside tasks 1 to 3, 6 and 8"
        );
    }

    #[test]
    fn the_status_menu_offers_the_standard_set_without_the_current_status() {
        let offered = status_choices(WorkStatus::InProgress);
        assert!(!offered.contains(&WorkStatus::InProgress));
        assert!(offered.contains(&WorkStatus::Pending));
        assert_eq!(offered.len(), MENU_STATUSES.len() - 1);
        assert_eq!(
            status_choices(WorkStatus::Backlog).len(),
            MENU_STATUSES.len()
        );
    }

    #[test]
    fn the_screen_builds_its_rail_cards_properties_keys_and_toolbar() {
        let plan_id = PlanId::new_v7();
        let mut first = task(plan_id, 1, WorkStatus::Completed);
        first.wave = Some(1);
        let mut second = task(plan_id, 2, WorkStatus::InProgress);
        second.wave = Some(2);
        let mut third = task(plan_id, 3, WorkStatus::Pending);
        third.wave = Some(2);
        let screen = loaded(vec![first.clone(), second.clone(), third.clone()], plan_id);

        let shown = view(&screen, second.id, &TaskPanel::default());
        assert_eq!(shown.meta, ["Wave 2, alongside task 3"]);
        assert_eq!(shown.builds_on.len(), 1);
        assert_eq!(shown.builds_on[0].number, 1);
        assert_eq!(shown.builds_on[0].status_label, "Done");
        assert_eq!(shown.rail.row_count(), 3);
        assert!(
            shown
                .rail
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.selected)
        );
        let stepper = shown.stepper.expect("a stepper");
        assert_eq!((stepper.position, stepper.total), (2, 3));
        assert_eq!(shown.progress_label, "1 of 3 tasks done");
        let labels: Vec<&str> = shown.properties.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Status", "Category", "Wave", "Assignee", "Skill", "Created", "Updated"
            ]
        );
        let key = |label: &str| {
            shown
                .keys
                .iter()
                .find(|k| k.label == label)
                .and_then(|k| k.key.clone())
        };
        assert_eq!(key("Previous task").as_deref(), Some(PREVIOUS_KEY));
        assert_eq!(key("Next task").as_deref(), Some(NEXT_KEY));
        assert_eq!(key("Back to the plan").as_deref(), Some("Esc"));

        let bar = toolbar(&screen, second.id);
        assert_eq!(
            bar.breadcrumb.as_ref().map(|b| b.text()).as_deref(),
            Some("Plans / Spikes / Task 2")
        );
        assert_eq!(
            bar.stepper.as_ref().map(|s| s.label.as_str()),
            Some("2 of 3")
        );
        assert!(bar.primary.is_none(), "run.start cannot begin at a task");
        let menu = &bar.menus[0];
        assert_eq!(menu.label, "Running");
        assert!(menu.entries.iter().all(|e| e.label != "Running"));
        assert!(menu.disabled_reason.is_none());
    }

    #[test]
    fn a_running_task_in_a_stale_run_reads_stalled_and_offers_to_reset() {
        let plan_id = PlanId::new_v7();
        let running = task(plan_id, 1, WorkStatus::InProgress);
        let mut screen = loaded(vec![running.clone()], plan_id);
        screen.update(Event::Loaded {
            plan_id,
            plan: Some(plan("Spikes", WorkStatus::InProgress, 1)),
            tasks: vec![running.clone()],
            runs: vec![run(plan_id, RunStatus::Stale)],
        });
        let shown = view(&screen, running.id, &TaskPanel::default());
        assert!(shown.stalled);
        assert_eq!(shown.status_label, "Running, stalled");
        assert_eq!(shown.tone, Tone::Warning);
        let notice = shown
            .panel
            .output_notice
            .expect("an empty output explains itself");
        assert!(notice.title.contains("gone quiet"));
        assert_eq!(
            notice.action.map(|a| a.intent),
            Some(Intent::SetTaskStatus {
                task_id: running.id.to_string(),
                status: "PENDING".to_owned(),
            })
        );
        let bar = toolbar(&screen, running.id);
        assert_eq!(bar.menus[0].label, "Running, stalled");
    }
}
