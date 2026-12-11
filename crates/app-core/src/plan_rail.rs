//! The plan's task rail: its tasks in run order, grouped under wave headers, mapped into the
//! generic [`RailView`]. Used by the Run and Task details screens.
//!
//! A task is "stalled" when it is in progress and the plan's newest run is stale (contact with the
//! agent was lost). Tasks with no wave are not grouped; they stay in their position.

use std::collections::BTreeMap;

use ot_client::domain::{RunStatus, Task, WorkStatus};

use crate::common::{IN_REVIEW, Tone};
use crate::rail::{RailGroupView, RailRowView, RailView};

/// Whether a task has reached an end: nothing is left to wait for.
const fn is_finished(status: WorkStatus) -> bool {
    matches!(
        status,
        WorkStatus::Completed | WorkStatus::Canceled | WorkStatus::Skipped | WorkStatus::Promoted
    )
}

/// Whether a task has not started.
const fn is_waiting(status: WorkStatus) -> bool {
    matches!(
        status,
        WorkStatus::Pending | WorkStatus::Queued | WorkStatus::Backlog
    )
}

/// The one-line note for `wave`, given every wave's tasks' statuses (ascending by wave).
fn wave_note(wave: i64, waves: &BTreeMap<i64, Vec<WorkStatus>>) -> String {
    let statuses = &waves[&wave];
    let finished = statuses.iter().filter(|s| is_finished(**s)).count();
    if finished == statuses.len() {
        return "Done".to_owned();
    }
    if statuses.iter().all(|s| is_waiting(*s)) {
        let blocking = waves
            .range(..wave)
            .rev()
            .find(|(_, s)| s.iter().any(|s| !is_finished(*s)))
            .map(|(w, _)| *w);
        if let Some(earlier) = blocking {
            return format!("Waits on wave {earlier}");
        }
    }
    format!("{finished} of {} done", statuses.len())
}

/// What the rail needs to know of one task: a screen that holds less than a full [`Task`] (the run
/// screen's snapshot) builds these.
#[derive(Clone, Copy, Debug)]
pub struct RailTask<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub status: WorkStatus,
    /// Its work waits for the reviewer.
    pub in_review: bool,
    pub wave: Option<i64>,
    pub sort_order: i64,
}

/// The rail of a plan's `tasks`: in `sort_order`, grouped by wave (a new group where the wave
/// changes), `current` selected. `latest_run` is the plan's newest run status, for "Stalled".
#[must_use]
pub fn plan_task_rail(
    tasks: &[Task],
    current: Option<&str>,
    latest_run: Option<RunStatus>,
) -> RailView {
    let ids: Vec<String> = tasks.iter().map(|t| t.id.to_string()).collect();
    let items: Vec<RailTask<'_>> = tasks
        .iter()
        .zip(&ids)
        .map(|(t, id)| RailTask {
            id,
            title: &t.title,
            status: t.status,
            in_review: t.in_review(),
            wave: t.wave,
            sort_order: t.sort_order,
        })
        .collect();
    rail_of(&items, current, latest_run)
}

/// [`plan_task_rail`] over [`RailTask`]s.
#[must_use]
pub fn rail_of(
    tasks: &[RailTask<'_>],
    current: Option<&str>,
    latest_run: Option<RunStatus>,
) -> RailView {
    let mut ordered: Vec<&RailTask<'_>> = tasks.iter().collect();
    ordered.sort_by_key(|t| t.sort_order);

    let mut waves: BTreeMap<i64, Vec<WorkStatus>> = BTreeMap::new();
    for task in &ordered {
        if let Some(wave) = task.wave {
            waves.entry(wave).or_default().push(task.status);
        }
    }

    let run_stale = latest_run == Some(RunStatus::Stale);
    let mut groups: Vec<RailGroupView> = Vec::new();
    let mut open_wave: Option<Option<i64>> = None;
    for (index, task) in ordered.iter().enumerate() {
        if open_wave != Some(task.wave) {
            open_wave = Some(task.wave);
            groups.push(RailGroupView {
                header: task.wave.map(|w| format!("Wave {w}")),
                note: task.wave.map(|w| wave_note(w, &waves)),
                rows: Vec::new(),
            });
        }
        let stalled = run_stale && task.status == WorkStatus::InProgress;
        let (tone, status) = if task.in_review && !is_finished(task.status) {
            (Tone::Warning, Some(IN_REVIEW.to_owned()))
        } else if stalled {
            (Tone::Warning, Some("Stalled".to_owned()))
        } else {
            (
                Tone::of_work(task.status),
                (task.status == WorkStatus::Completed).then(|| "Done".to_owned()),
            )
        };
        if let Some(group) = groups.last_mut() {
            group.rows.push(RailRowView {
                selected: current == Some(task.id),
                id: task.id.to_owned(),
                tone,
                icon: None,
                key: (index + 1).to_string(),
                title: task.title.to_owned(),
                status,
            });
        }
    }
    RailView { groups }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::PlanId;

    use super::*;
    use crate::testing::task;

    fn waved(plan: PlanId, n: i64, status: WorkStatus, wave: Option<i64>) -> Task {
        let mut t = task(plan, n, status);
        t.wave = wave;
        t
    }

    #[test]
    fn groups_by_wave_with_notes() {
        let p = PlanId::new_v7();
        let tasks = vec![
            waved(p, 1, WorkStatus::Completed, Some(1)),
            waved(p, 2, WorkStatus::Completed, Some(1)),
            waved(p, 3, WorkStatus::Completed, Some(2)),
            waved(p, 4, WorkStatus::InProgress, Some(2)),
            waved(p, 5, WorkStatus::Pending, Some(3)),
            waved(p, 6, WorkStatus::Pending, Some(4)),
        ];
        let rail = plan_task_rail(&tasks, None, None);
        let headers: Vec<_> = rail
            .groups
            .iter()
            .map(|g| (g.header.clone().unwrap(), g.note.clone().unwrap()))
            .collect();
        assert_eq!(
            headers,
            [
                ("Wave 1".to_owned(), "Done".to_owned()),
                ("Wave 2".to_owned(), "1 of 2 done".to_owned()),
                ("Wave 3".to_owned(), "Waits on wave 2".to_owned()),
                ("Wave 4".to_owned(), "Waits on wave 3".to_owned()),
            ]
        );
        assert_eq!(rail.row_count(), 6);
        assert_eq!(rail.groups[1].rows[1].key, "4");
    }

    #[test]
    fn a_wave_with_nothing_unfinished_before_it_is_zero_done() {
        let p = PlanId::new_v7();
        let tasks = vec![
            waved(p, 1, WorkStatus::Completed, Some(1)),
            waved(p, 2, WorkStatus::Pending, Some(2)),
            waved(p, 3, WorkStatus::Pending, Some(2)),
        ];
        let rail = plan_task_rail(&tasks, None, None);
        assert_eq!(rail.groups[1].note.as_deref(), Some("0 of 2 done"));
    }

    #[test]
    fn tasks_without_a_wave_are_ungrouped_in_position() {
        let p = PlanId::new_v7();
        let mut tasks = vec![
            waved(p, 3, WorkStatus::Pending, None),
            waved(p, 1, WorkStatus::Pending, None),
            waved(p, 2, WorkStatus::Pending, None),
        ];
        tasks[0].title = "last".to_owned();
        let rail = plan_task_rail(&tasks, None, None);
        assert_eq!(rail.groups.len(), 1);
        assert!(rail.groups[0].header.is_none() && rail.groups[0].note.is_none());
        let rows = &rail.groups[0].rows;
        assert_eq!(rows[0].title, "task 1");
        assert_eq!(rows[2].title, "last");
        assert_eq!(rows[2].key, "3");
    }

    #[test]
    fn stalled_is_an_in_progress_task_with_a_stale_run() {
        let p = PlanId::new_v7();
        let tasks = vec![
            waved(p, 1, WorkStatus::Completed, None),
            waved(p, 2, WorkStatus::InProgress, None),
        ];
        let stale = plan_task_rail(&tasks, None, Some(RunStatus::Stale));
        let rows = &stale.groups[0].rows;
        assert_eq!(rows[0].status.as_deref(), Some("Done"));
        assert_eq!(rows[1].status.as_deref(), Some("Stalled"));
        assert_eq!(rows[1].tone, Tone::Warning);

        let live = plan_task_rail(&tasks, None, Some(RunStatus::InProgress));
        assert_eq!(live.groups[0].rows[1].status, None);
        assert_eq!(live.groups[0].rows[1].tone, Tone::Active);
    }

    #[test]
    fn the_current_task_is_selected() {
        let p = PlanId::new_v7();
        let tasks = vec![
            waved(p, 1, WorkStatus::Pending, None),
            waved(p, 2, WorkStatus::Pending, None),
        ];
        let id = tasks[1].id.to_string();
        let rail = plan_task_rail(&tasks, Some(&id), None);
        let rows = &rail.groups[0].rows;
        assert!(!rows[0].selected);
        assert!(rows[1].selected);
        assert_eq!(rows[1].id, id);
    }
}
