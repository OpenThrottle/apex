//! What a run's tasks reported at its end (OT plan 01a26736): one plan-output block listing each
//! task's `Not verified`, `Decided without the user` and `Obstacles` items, and the trust calls among them that
//! tag the plan `needs-review` and notify. Unverified items never fail a run; the draft pull
//! request is where they are reviewed.

use std::fmt::Write as _;

use ot_store::domain::{Reported, TaskCaveats};

use crate::pr_body::BodyTask;

/// What a heading the agent left out is listed as.
const NOT_REPORTED: &str = "the agent did not report";

/// The plan-output block for `tasks` (the ones the run shipped or checked, in the plan's order),
/// or `None` when there are none. Each task is named, then its two headings: the items, `None`,
/// or that the agent did not report.
pub(crate) fn block(tasks: &[BodyTask]) -> Option<String> {
    if tasks.is_empty() {
        return None;
    }
    let mut out = String::from("[loop] caveats reported by the run's tasks:");
    for task in tasks {
        let _ = write!(out, "\n{}", task.title.trim());
        let caveats = task.caveats.as_ref();
        heading(
            &mut out,
            "Not verified",
            caveats.map(|c| &c.not_verified),
            |item| item.trim().to_owned(),
        );
        heading(
            &mut out,
            "Decided without the user",
            caveats.map(|c| &c.decided),
            |decision| {
                if decision.trust {
                    format!("[trust] {}", decision.text.trim())
                } else {
                    decision.text.trim().to_owned()
                }
            },
        );
        // Information, not a review item: listed only when the task hit something.
        if let Some(Reported::Items(items)) = caveats.map(|c| &c.obstacles) {
            let _ = write!(out, "\n  Obstacles:");
            for item in items {
                let _ = write!(out, "\n    - {}", item.trim());
            }
        }
    }
    Some(out)
}

fn heading<T>(
    out: &mut String,
    label: &str,
    reported: Option<&Reported<T>>,
    item: impl Fn(&T) -> String,
) {
    match reported {
        None | Some(Reported::NotReported) => {
            let _ = write!(out, "\n  {label}: {NOT_REPORTED}");
        }
        Some(Reported::Nothing) => {
            let _ = write!(out, "\n  {label}: None");
        }
        Some(Reported::Items(items)) => {
            let _ = write!(out, "\n  {label}:");
            for it in items {
                let _ = write!(out, "\n    - {}", item(it));
            }
        }
    }
}

/// The trust calls among `tasks`' decisions, each as `<task title>: <decision>`, in the plan's
/// order. Empty when no task made one.
pub(crate) fn trust_items(tasks: &[BodyTask]) -> Vec<String> {
    tasks
        .iter()
        .flat_map(|task| {
            task.caveats
                .iter()
                .flat_map(|caveats: &TaskCaveats| caveats.decided.items())
                .filter(|decision| decision.trust)
                .map(|decision| format!("{}: {}", task.title.trim(), decision.text.trim()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{Decision, TaskId};

    use super::*;

    fn task(title: &str, caveats: Option<TaskCaveats>) -> BodyTask {
        BodyTask {
            id: TaskId::new_v7(),
            title: title.to_owned(),
            caveats,
            screenshots: Vec::new(),
        }
    }

    fn decision(text: &str, trust: bool) -> Decision {
        Decision {
            text: text.to_owned(),
            trust,
        }
    }

    #[test]
    fn the_block_lists_each_tasks_items_none_and_silence() {
        let tasks = [
            task(
                "Parse",
                Some(TaskCaveats {
                    not_verified: Reported::Items(vec!["the whole gate".to_owned()]),
                    decided: Reported::Items(vec![
                        decision("one JSON column", false),
                        decision("otd copies images only", true),
                    ]),
                    obstacles: Reported::NotReported,
                }),
            ),
            task(
                "Title",
                Some(TaskCaveats {
                    not_verified: Reported::Nothing,
                    decided: Reported::NotReported,
                    obstacles: Reported::NotReported,
                }),
            ),
            task("Quiet", None),
        ];
        assert_eq!(
            block(&tasks).as_deref(),
            Some(
                "[loop] caveats reported by the run's tasks:\n\
                 Parse\n  Not verified:\n    - the whole gate\n  \
                 Decided without the user:\n    - one JSON column\n    \
                 - [trust] otd copies images only\n\
                 Title\n  Not verified: None\n  \
                 Decided without the user: the agent did not report\n\
                 Quiet\n  Not verified: the agent did not report\n  \
                 Decided without the user: the agent did not report"
            )
        );
        assert_eq!(block(&[]), None);
    }

    #[test]
    fn only_trust_decisions_are_trust_items() {
        let tasks = [
            task(
                "Screenshots",
                Some(TaskCaveats {
                    not_verified: Reported::Nothing,
                    decided: Reported::Items(vec![
                        decision("named by task id", false),
                        decision(" agents' paths are read by otd ", true),
                    ]),
                    obstacles: Reported::NotReported,
                }),
            ),
            task("Quiet", None),
        ];
        assert_eq!(
            trust_items(&tasks),
            ["Screenshots: agents' paths are read by otd"]
        );
        assert!(trust_items(&tasks[1..]).is_empty());
    }
}
