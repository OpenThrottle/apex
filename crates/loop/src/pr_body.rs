//! A loop pull request's body (OT plan 01a26736): a `## Summary` the text generator writes (or
//! the plan's own summary when it does not), then the factual sections the runner writes from
//! recorded data, never from a model: `## Testing` from the run's gate record, `## Not verified`
//! and `## Decided without you` from each task's caveats. Screenshots are named as recorded
//! locally; they are never uploaded.

use crate::summary::without_unshipped_note;
use std::fmt::Write as _;

use ot_store::domain::{
    CommandOutcome, Decision, GateRecord, GateScope, Plan, Reported, TaskCaveats, TaskCheckOutcome,
    TaskId,
};

/// What the body says of one task the pull request ships.
#[derive(Clone, Debug)]
pub(crate) struct BodyTask {
    pub(crate) id: TaskId,
    pub(crate) title: String,
    /// What its final reply reported; `None` when no loop turn ended it with the headings parsed.
    pub(crate) caveats: Option<TaskCaveats>,
    /// The file names of its screenshots, as otd keeps them.
    pub(crate) screenshots: Vec<String>,
}

/// What a task that did not give a heading is listed as.
const NOT_REPORTED: &str = "the agent did not report";

/// The Summary when the text generator is off or its text was refused: the plan's summary field,
/// then the titles of the tasks the pull request ships.
pub(crate) fn fallback_summary(plan: &Plan, tasks: &[BodyTask]) -> String {
    let mut summary = String::new();
    // Not the note of an earlier run's refused push: this pull request ships that work.
    summary.push_str(&without_unshipped_note(
        plan.summary.as_deref().unwrap_or_default(),
    ));
    if !tasks.is_empty() {
        if !summary.is_empty() {
            summary.push_str("\n\n");
        }
        for task in tasks {
            let _ = writeln!(summary, "- {}", task.title.trim());
        }
    }
    let summary = summary.trim_end();
    if summary.is_empty() {
        plan.title.trim().to_owned()
    } else {
        summary.to_owned()
    }
}

/// The `## Summary` section of a generated body, without any other section the model added: the
/// runner writes those. `None` when the body has no Summary heading or nothing under it.
pub(crate) fn generated_summary(body: &str) -> Option<String> {
    let mut lines = body.lines();
    lines.find(|line| line.trim().eq_ignore_ascii_case("## summary"))?;
    let summary: Vec<&str> = lines
        .take_while(|line| !line.trim_start().starts_with("## "))
        .collect();
    let summary = summary.join("\n");
    let summary = summary.trim();
    (!summary.is_empty()).then(|| summary.to_owned())
}

/// The body: `summary` under `## Summary`, then Testing from `gate` (`head` is the commit the pull
/// request opens on), Not verified and Decided without you from `tasks`.
pub(crate) fn body(summary: &str, gate: &GateRecord, head: &str, tasks: &[BodyTask]) -> String {
    let mut body = format!("## Summary\n\n{}\n\n", summary.trim());
    body.push_str("## Testing\n\n");
    body.push_str(&testing(gate, head, tasks));
    body.push_str("\n\n## Not verified\n\n");
    body.push_str(&not_verified(tasks));
    body.push_str("\n\n## Decided without you\n\n");
    body.push_str(&decided(tasks));
    body
}

/// `body` with `note` as the last paragraph of its `## Testing` section; a body with none gets
/// a Testing section holding the note, at the end.
pub(crate) fn with_testing_note(body: &str, note: &str) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let Some(start) = lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case("## testing"))
    else {
        let body = body.trim_end();
        let gap = if body.is_empty() { "" } else { "\n\n" };
        return format!("{body}{gap}## Testing\n\n{note}\n");
    };
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.trim_start().starts_with("## "))
        .map_or(lines.len(), |at| start + 1 + at);
    let mut out: Vec<&str> = lines[..end].to_vec();
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
    }
    let mut text = out.join("\n");
    text.push_str("\n\n");
    text.push_str(note);
    text.push('\n');
    if end < lines.len() {
        text.push('\n');
        text.push_str(&lines[end..].join("\n"));
        text.push('\n');
    }
    text
}

fn code_list(commands: &[String]) -> String {
    commands
        .iter()
        .map(|command| format!("`{command}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fix_turns(turns: u32) -> String {
    match turns {
        1 => "1 fix turn".to_owned(),
        n => format!("{n} fix turns"),
    }
}

fn testing(gate: &GateRecord, head: &str, tasks: &[BodyTask]) -> String {
    let mut out = String::new();
    if !tasks.is_empty() {
        out.push_str("Each task's check:\n\n");
        for task in tasks {
            let check = gate.tasks.iter().find(|check| check.task_id == task.id);
            let line = match check {
                None => "no check was recorded".to_owned(),
                Some(check) => {
                    let ran = if check.commands.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", code_list(&check.commands))
                    };
                    match check.outcome {
                        TaskCheckOutcome::Passed if check.commands.is_empty() => {
                            "nothing to run: the validation list is empty".to_owned()
                        }
                        TaskCheckOutcome::Passed => format!("passed{ran}"),
                        TaskCheckOutcome::PassedAfterFix => {
                            format!("passed after a fix turn{ran}")
                        }
                        TaskCheckOutcome::Skipped => {
                            "skipped: the last task, checked by the final gate".to_owned()
                        }
                        TaskCheckOutcome::Failed => format!("failed after a fix turn{ran}"),
                    }
                }
            };
            let _ = writeln!(out, "- {}: {line}", task.title.trim());
        }
        out.push('\n');
    }
    let head = head.get(..12).unwrap_or(head);
    match &gate.final_gate {
        None => {
            let _ = write!(out, "No final gate ran on the head commit `{head}`.");
        }
        Some(final_gate) => {
            if let Some(error) = &final_gate.error {
                let _ = write!(
                    out,
                    "The final gate could not run on the head commit `{head}`: {}",
                    error.lines().next().unwrap_or_default().trim()
                );
            } else {
                let _ = writeln!(
                    out,
                    "The final gate {} on the head commit `{head}`{}:\n",
                    if final_gate.passed {
                        "passed"
                    } else {
                        "failed"
                    },
                    if final_gate.fix_turns > 0 {
                        format!(" after {}", fix_turns(final_gate.fix_turns))
                    } else {
                        String::new()
                    }
                );
                for command in &final_gate.commands {
                    let outcome = match command.outcome {
                        CommandOutcome::Passed => "passed",
                        CommandOutcome::Failed => "failed",
                        CommandOutcome::NotRun => "not run",
                    };
                    let mut notes = Vec::new();
                    match command.scope {
                        Some(GateScope::Scoped) => notes.push("scoped to the branch's changes"),
                        Some(GateScope::Whole) => notes.push("the whole gate"),
                        None => {}
                    }
                    let turns;
                    if command.fix_turns > 0 {
                        turns = format!("{} after it failed", fix_turns(command.fix_turns));
                        notes.push(&turns);
                    }
                    let notes = if notes.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", notes.join(", "))
                    };
                    let _ = writeln!(out, "- `{}`: {outcome}{notes}", command.command);
                }
            }
        }
    }
    let shots: Vec<&BodyTask> = tasks.iter().filter(|t| !t.screenshots.is_empty()).collect();
    if !shots.is_empty() {
        let _ = write!(
            out,
            "\n\nScreenshots, kept on the machine that ran the loop (not uploaded):\n\n"
        );
        for task in shots {
            let names: Vec<String> = task
                .screenshots
                .iter()
                .map(|name| format!("`{name}`"))
                .collect();
            let _ = writeln!(out, "- {}: {}", task.title.trim(), names.join(", "));
        }
    }
    out.trim_end().to_owned()
}

/// Each task's entry under a caveat heading: its title, then its items as bullets; a task that
/// did not report says so, and one that reported `None` is left out. `None.` when no task is
/// listed.
fn section<T>(
    tasks: &[BodyTask],
    pick: impl Fn(&TaskCaveats) -> &Reported<T>,
    item: impl Fn(&T) -> String,
    order: impl Fn(&[T]) -> Vec<&T>,
) -> String {
    let mut out = String::new();
    for task in tasks {
        let reported = task.caveats.as_ref().map(&pick);
        let title = task.title.trim();
        match reported {
            None | Some(Reported::NotReported) => {
                let _ = writeln!(out, "**{title}**: {NOT_REPORTED}.\n");
            }
            Some(Reported::Nothing) => {}
            Some(Reported::Items(items)) => {
                let _ = writeln!(out, "**{title}**\n");
                for it in order(items) {
                    let _ = writeln!(out, "- {}", item(it));
                }
                out.push('\n');
            }
        }
    }
    let out = out.trim_end();
    if out.is_empty() {
        "None.".to_owned()
    } else {
        out.to_owned()
    }
}

fn not_verified(tasks: &[BodyTask]) -> String {
    section(
        tasks,
        |caveats| &caveats.not_verified,
        |item: &String| item.trim().to_owned(),
        |items| items.iter().collect(),
    )
}

fn decided(tasks: &[BodyTask]) -> String {
    section(
        tasks,
        |caveats| &caveats.decided,
        |decision: &Decision| {
            if decision.trust {
                format!("**[trust]** {}", decision.text.trim())
            } else {
                decision.text.trim().to_owned()
            }
        },
        |items| {
            items
                .iter()
                .filter(|d| d.trust)
                .chain(items.iter().filter(|d| !d.trust))
                .collect()
        },
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_testing_note_goes_at_the_end_of_the_testing_section() {
        let body =
            "## Summary\n\nIt adds.\n\n## Testing\n\nAll green.\n\n## Not verified\n\nNone.\n";
        let got = super::with_testing_note(body, "carried forward");
        assert_eq!(
            got,
            "## Summary\n\nIt adds.\n\n## Testing\n\nAll green.\n\ncarried forward\n\n## Not verified\n\nNone.\n"
        );
        let bare = super::with_testing_note("## Summary\n\nIt adds.", "carried forward");
        assert_eq!(
            bare,
            "## Summary\n\nIt adds.\n\n## Testing\n\ncarried forward\n"
        );
    }

    use ot_store::domain::{FinalGate, GateCommand, TaskCheck, UnixMillis, WorkStatus};

    use super::*;

    fn plan(summary: Option<&str>) -> Plan {
        Plan {
            id: ot_store::domain::PlanId::new_v7(),
            title: "Carry caveats".to_owned(),
            description: Some("v1 code that is not in the diff".to_owned()),
            status: WorkStatus::InProgress,
            author: "a".to_owned(),
            category: "feature".to_owned(),
            summary: summary.map(str::to_owned),
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            completed_at: None,
            assignee: None,
            run_config: None,
            job_run_hooks: None,
            repository_id: None,
            project_id: None,
        }
    }

    fn task(title: &str, caveats: Option<TaskCaveats>) -> BodyTask {
        BodyTask {
            id: TaskId::new_v7(),
            title: title.to_owned(),
            caveats,
            screenshots: Vec::new(),
        }
    }

    fn nothing() -> TaskCaveats {
        TaskCaveats {
            not_verified: Reported::Nothing,
            decided: Reported::Nothing,
            obstacles: Reported::NotReported,
        }
    }

    fn check(task: &BodyTask, outcome: TaskCheckOutcome) -> TaskCheck {
        TaskCheck {
            task_id: task.id,
            title: task.title.clone(),
            outcome,
            commands: if outcome == TaskCheckOutcome::Skipped {
                Vec::new()
            } else {
                vec!["cargo xtask validate-task".to_owned()]
            },
        }
    }

    fn green_gate(fix_turns: u32) -> FinalGate {
        FinalGate {
            commands: vec![GateCommand {
                command: "cargo xtask ci --base origin/main".to_owned(),
                outcome: CommandOutcome::Passed,
                scope: Some(GateScope::Scoped),
                fix_turns,
            }],
            fix_turns,
            passed: true,
            error: None,
        }
    }

    #[test]
    fn a_run_with_no_caveats_says_none_and_states_its_checks() {
        let tasks = vec![task("Add the column", Some(nothing()))];
        let gate = GateRecord {
            tasks: vec![check(&tasks[0], TaskCheckOutcome::Passed)],
            final_gate: Some(green_gate(0)),
            head_sha: None,
        };
        let body = body("It adds a column.", &gate, "0123456789abcdef", &tasks);
        assert_eq!(
            body,
            "## Summary\n\nIt adds a column.\n\n## Testing\n\nEach task's check:\n\n\
             - Add the column: passed (`cargo xtask validate-task`)\n\n\
             The final gate passed on the head commit `0123456789ab`:\n\n\
             - `cargo xtask ci --base origin/main`: passed (scoped to the branch's changes)\n\n\
             ## Not verified\n\nNone.\n\n## Decided without you\n\nNone."
        );
    }

    #[test]
    fn a_gate_fix_turn_and_a_skipped_validation_are_stated() {
        let tasks = vec![
            task("First", Some(nothing())),
            task("Last", Some(nothing())),
        ];
        let gate = GateRecord {
            tasks: vec![
                check(&tasks[0], TaskCheckOutcome::PassedAfterFix),
                check(&tasks[1], TaskCheckOutcome::Skipped),
            ],
            final_gate: Some(green_gate(1)),
            head_sha: None,
        };
        let testing = testing(&gate, "abc", &tasks);
        assert!(
            testing.contains("- First: passed after a fix turn (`cargo xtask validate-task`)"),
            "{testing}"
        );
        assert!(
            testing.contains("- Last: skipped: the last task, checked by the final gate"),
            "{testing}"
        );
        assert!(
            testing.contains("The final gate passed on the head commit `abc` after 1 fix turn:"),
            "{testing}"
        );
        assert!(
            testing.contains("passed (scoped to the branch's changes, 1 fix turn after it failed)"),
            "{testing}"
        );
    }

    #[test]
    fn a_red_or_missing_final_gate_is_stated() {
        let mut red = green_gate(1);
        red.passed = false;
        red.commands[0].outcome = CommandOutcome::Failed;
        red.commands[0].scope = Some(GateScope::Whole);
        red.commands.push(GateCommand {
            command: "cargo deny check".to_owned(),
            outcome: CommandOutcome::NotRun,
            scope: None,
            fix_turns: 0,
        });
        let gate = GateRecord {
            final_gate: Some(red),
            ..GateRecord::default()
        };
        let testing = testing(&gate, "abc", &[]);
        assert!(testing.contains("The final gate failed"), "{testing}");
        assert!(
            testing.contains("failed (the whole gate, 1 fix turn"),
            "{testing}"
        );
        assert!(
            testing.contains("- `cargo deny check`: not run"),
            "{testing}"
        );
        assert_eq!(
            super::testing(&GateRecord::default(), "abc", &[]),
            "No final gate ran on the head commit `abc`."
        );
    }

    #[test]
    fn a_task_that_did_not_report_says_so() {
        let half = TaskCaveats {
            not_verified: Reported::Items(vec!["no screenshot was recorded".to_owned()]),
            decided: Reported::NotReported,
            obstacles: Reported::NotReported,
        };
        let tasks = vec![task("Quiet", None), task("Half", Some(half))];
        let body = body("S", &GateRecord::default(), "abc", &tasks);
        assert!(
            body.contains(
                "## Not verified\n\n**Quiet**: the agent did not report.\n\n**Half**\n\n\
                 - no screenshot was recorded\n\n## Decided"
            ),
            "{body}"
        );
        assert!(
            body.ends_with(
                "## Decided without you\n\n**Quiet**: the agent did not report.\n\n\
                 **Half**: the agent did not report."
            ),
            "{body}"
        );
        assert!(body.contains("- Quiet: no check was recorded"), "{body}");
    }

    #[test]
    fn trust_decisions_come_first_and_are_marked() {
        let caveats = TaskCaveats {
            not_verified: Reported::Nothing,
            decided: Reported::Items(vec![
                Decision {
                    text: "named it foo".to_owned(),
                    trust: false,
                },
                Decision {
                    text: "otd may fetch example.com".to_owned(),
                    trust: true,
                },
            ]),
            obstacles: Reported::NotReported,
        };
        let tasks = vec![task("Fetch", Some(caveats))];
        assert_eq!(
            decided(&tasks),
            "**Fetch**\n\n- **[trust]** otd may fetch example.com\n- named it foo"
        );
    }

    #[test]
    fn screenshots_are_named_not_uploaded() {
        let mut shot = task("Rail", Some(nothing()));
        shot.screenshots = vec!["abc-rail.png".to_owned()];
        let testing = testing(&GateRecord::default(), "abc", &[shot]);
        assert!(
            testing.ends_with(
                "Screenshots, kept on the machine that ran the loop (not uploaded):\n\n\
                 - Rail: `abc-rail.png`"
            ),
            "{testing}"
        );
    }

    #[test]
    fn the_fallback_summary_is_the_plans_summary_then_the_task_titles() {
        let tasks = vec![task("One", None), task("Two", None)];
        assert_eq!(
            fallback_summary(&plan(Some("Carries caveats.")), &tasks),
            "Carries caveats.\n\n- One\n- Two"
        );
        assert_eq!(fallback_summary(&plan(None), &tasks), "- One\n- Two");
        assert_eq!(fallback_summary(&plan(Some(" ")), &[]), "Carry caveats");
    }

    #[test]
    fn only_the_generated_summary_is_kept() {
        assert_eq!(
            generated_summary("## Summary\n\nIt adds.\n\n## Testing\n\nAll green.").as_deref(),
            Some("It adds.")
        );
        assert_eq!(generated_summary("It adds."), None);
        assert_eq!(generated_summary("## Summary\n\n## Testing\nx"), None);
    }
}
