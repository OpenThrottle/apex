//! The prompt for one task's agent turn, built from the plan and task rows only, so it works on
//! any driver: no slash command, no MCP instruction, no skill reference.

use std::fmt::Write as _;

use ot_store::domain::{MessageKind, Plan, PlanMessage, Task, requirement_text};

/// What a prompt is built from.
#[derive(Clone, Copy, Debug)]
pub struct PromptInput<'a> {
    pub plan: &'a Plan,
    pub task: &'a Task,
    /// The plan's tasks already completed, in run order.
    pub done: &'a [Task],
    /// Operator messages claimed for this task.
    pub messages: &'a [PlanMessage],
    /// The commands the runner runs after this task's turn.
    pub validation: &'a [String],
    /// The commands the runner runs on the plan's final head: empty unless this is the last task.
    pub final_validation: &'a [String],
    /// The task's work is already committed, and this turn answers the reviewer's comments on it,
    /// which are among `messages`.
    pub answers_review: bool,
}

/// The task prompt.
#[must_use]
pub fn build_prompt(input: PromptInput<'_>) -> String {
    let PromptInput {
        plan,
        task,
        done,
        messages,
        validation,
        final_validation,
        answers_review,
    } = input;
    let mut prompt = String::from(
        "You are working one task from a plan, inside a git worktree at the repository root.\n",
    );
    let _ = write!(prompt, "\n# Plan\n{}\n", plan.title.trim());
    if let Some(description) = nonblank(plan.description.as_deref()) {
        let _ = writeln!(prompt, "\n{description}");
    }
    let _ = write!(prompt, "\n# Task\n{}\n", task.title.trim());
    if let Some(description) = nonblank(task.description.as_deref()) {
        let _ = writeln!(prompt, "\n{description}");
    }
    let requirements: Vec<String> = task
        .requirements
        .iter()
        .filter_map(|r| nonblank(Some(&requirement_text(r))).map(str::to_owned))
        .collect();
    if !requirements.is_empty() {
        prompt.push_str("\n# Acceptance criteria\n");
        for requirement in requirements {
            let _ = writeln!(prompt, "- {requirement}");
        }
    }
    if !done.is_empty() {
        prompt.push_str("\n# Done so far in this plan\n");
        for earlier in done {
            let summary = nonblank(earlier.summary.as_deref()).unwrap_or("(no summary)");
            let _ = writeln!(
                prompt,
                "- {}: {}",
                earlier.title.trim(),
                one_paragraph(summary)
            );
        }
    }
    if answers_review {
        prompt.push_str(
            "\n# Review\nThis task is already done and its work is committed on this branch. The \
             reviewer sent comments on it, quoted below with the line each is about. This turn is \
             to address every one, and only those: do not start the task over.\n",
        );
    }
    if !messages.is_empty() {
        prompt.push_str(
            "\n# Operator guidance\nA STEER overrides the task where they conflict; a QUEUE adds \
             to it.\n",
        );
        for message in messages {
            let kind = match message.kind {
                MessageKind::Steer => "STEER",
                MessageKind::Queue => "QUEUE",
            };
            let _ = writeln!(prompt, "- {kind}: {}", message.body.trim());
        }
    }
    prompt.push_str(
        "\n# Hard rules\n\
         - Do NOT commit, push, open a pull request, or change any plan or task status. The \
         runner validates and commits your work after you finish.\n\
         - Leave your changes in the working tree. Follow the repository's own AGENTS.md / \
         CLAUDE.md where they apply.\n\
         - Run a long command (a build, a test suite) in the foreground, with a timeout long \
         enough for it to finish. Do not run it in the background, schedule a wake-up, or end \
         your turn to wait while a command you need is still running.\n",
    );
    prompt.push_str(if answers_review {
        "- When you are done, reply with one short paragraph saying how you addressed each \
         comment: it is shown to the reviewer.\n"
    } else {
        "- When you are done, reply with one short paragraph saying what you changed: it becomes \
         the task's summary.\n"
    });
    if !validation.is_empty() {
        let _ = writeln!(
            prompt,
            "- After you finish, the runner runs {}. Do not run these yourself, even if the task \
             says they must pass: the runner's run is what satisfies that. You may run a narrow \
             check of what you changed, such as the tests of the code you touched, in the form \
             the repository's agent instructions give for one if they do (it may reuse the \
             runner's build). If a runner command fails, you get its output and one turn to fix \
             it.",
            code_list(validation)
        );
    }
    if !final_validation.is_empty() {
        let _ = writeln!(
            prompt,
            "- This is the plan's last task, so once it is done the runner also runs {} on the \
             whole plan. Do not run these yourself either.",
            code_list(final_validation)
        );
    }
    prompt
}

/// The commands as an inline-code list: `a`, `b`.
fn code_list(commands: &[String]) -> String {
    commands
        .iter()
        .map(|command| format!("`{}`", command.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The prompt for the one fix attempt after the commit was refused.
pub(crate) fn commit_fix_prompt(output: &str) -> String {
    format!(
        "The runner tried to commit your changes and the repository's commit hooks refused \
         them. Fix what the output below reports, leave the fix in the working tree (do NOT \
         commit), and reply with a one-paragraph summary.\n\n```\n{}\n```\n",
        tail(output, 80)
    )
}

/// The prompt for the one fix attempt after validation went red. `failure` is the failing
/// command's report: the command, its exit code and the tail of its output.
pub(crate) fn validation_fix_prompt(failure: &str) -> String {
    format!(
        "The runner validated your changes and validation failed. Fix what the output below \
         reports, leave the fix in the working tree (do NOT commit), and reply with a \
         one-paragraph summary.\n\n```\n{}\n```\n",
        tail(failure, 80)
    )
}

/// The prompt for a fix turn after the final gate went red on the squashed plan. `failure` is the
/// failing command's report; `done` are the plan's completed tasks, any of which may have caused
/// it. The session may be a new one, so the prompt stands on its own.
pub(crate) fn final_fix_prompt(plan_title: &str, done: &[Task], failure: &str) -> String {
    let tasks: String = done
        .iter()
        .map(|task| format!("- {}\n", one_paragraph(&task.title)))
        .collect();
    format!(
        "The runner ran the final checks on all the work of the plan \"{}\", squashed into one \
         commit, and validation failed. Fix what the output below reports, leave the fix in the \
         working tree (do NOT commit, push or open a pull request), and reply with a \
         one-paragraph summary. The failure may come from any of the plan's completed tasks, not \
         only the last:\n\n{tasks}\n```\n{}\n```\n",
        one_paragraph(plan_title),
        tail(failure, 80)
    )
}

fn nonblank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

fn one_paragraph(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The last `lines` lines of `text`.
pub(crate) fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.trim_end().lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{MessageId, MessageStatus, PlanId, TaskId, UnixMillis, WorkStatus};

    use super::*;

    fn plan() -> Plan {
        Plan {
            id: PlanId::new_v7(),
            title: "Greet".to_owned(),
            description: Some("Say hello in files.".to_owned()),
            status: WorkStatus::InProgress,
            author: "a".to_owned(),
            category: "c".to_owned(),
            summary: None,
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

    fn task(plan: &Plan, title: &str, summary: Option<&str>) -> Task {
        Task {
            id: TaskId::new_v7(),
            plan_id: plan.id,
            title: title.to_owned(),
            description: Some("Details.".to_owned()),
            category: None,
            status: WorkStatus::Pending,
            summary: summary.map(str::to_owned),
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            completed_at: None,
            assignee: None,
            requirements: vec!["hello.txt exists".into()],
            wave: None,
            parent_task_id: None,
            skill_slug: None,
            review: None,
        }
    }

    #[test]
    fn the_prompt_carries_the_rows_and_the_rules() {
        let plan = plan();
        let first = task(&plan, "Create hello.txt", Some("Created it\nwith hi."));
        let second = task(&plan, "Append a line", None);
        let message = PlanMessage {
            id: MessageId::new_v7(),
            plan_id: plan.id,
            kind: MessageKind::Steer,
            body: "Use LF line endings.".to_owned(),
            task_id: None,
            status: MessageStatus::Delivered,
            delivered_to_run_id: None,
            delivered_to_task_id: None,
            created_at: UnixMillis(0),
            delivered_at: None,
        };
        let prompt = build_prompt(PromptInput {
            plan: &plan,
            task: &second,
            done: std::slice::from_ref(&first),
            messages: std::slice::from_ref(&message),
            validation: &[],
            final_validation: &[],
            answers_review: false,
        });
        for expected in [
            "# Plan\nGreet\n\nSay hello in files.",
            "# Task\nAppend a line\n\nDetails.",
            "# Acceptance criteria\n- hello.txt exists",
            "# Done so far in this plan\n- Create hello.txt: Created it with hi.",
            "- STEER: Use LF line endings.",
            "Do NOT commit",
        ] {
            assert!(
                prompt.contains(expected),
                "missing {expected:?} in:\n{prompt}"
            );
        }
    }

    #[test]
    fn empty_sections_are_left_out() {
        let plan = plan();
        let mut only = task(&plan, "Only", None);
        only.requirements.clear();
        let prompt = build_prompt(PromptInput {
            plan: &plan,
            task: &only,
            done: &[],
            messages: &[],
            validation: &[],
            final_validation: &[],
            answers_review: false,
        });
        assert!(!prompt.contains("# Acceptance criteria"));
        assert!(!prompt.contains("# Done so far"));
        assert!(!prompt.contains("# Operator guidance"));
    }

    #[test]
    fn the_prompt_names_the_runners_commands_and_says_not_to_run_them() {
        let plan = plan();
        let only = task(&plan, "Only", None);
        let validation = vec!["cargo xtask validate-task --base {taskStartSha}".to_owned()];
        let last = vec!["cargo xtask ci".to_owned()];
        let input = |validation, final_validation| PromptInput {
            plan: &plan,
            task: &only,
            done: &[],
            messages: &[],
            validation,
            final_validation,
            answers_review: false,
        };
        let prompt = build_prompt(input(&validation, &last));
        for expected in [
            "the runner runs `cargo xtask validate-task --base {taskStartSha}`. Do not run these \
             yourself, even if the task says they must pass: the runner's run is what satisfies \
             that.",
            "You may run a narrow check of what you changed",
            "you get its output and one turn to fix it.",
            "This is the plan's last task, so once it is done the runner also runs \
             `cargo xtask ci` on the whole plan. Do not run these yourself either.",
        ] {
            assert!(
                prompt.contains(expected),
                "missing {expected:?} in:\n{prompt}"
            );
        }
        let not_last = build_prompt(input(&validation, &[]));
        assert!(!not_last.contains("last task"));
        let none = build_prompt(input(&[], &[]));
        assert!(!none.contains("the runner runs"));
        assert!(!none.contains("last task"));
    }

    #[test]
    fn the_prompt_says_to_wait_for_long_commands_in_the_foreground() {
        let plan = plan();
        let only = task(&plan, "Only", None);
        let prompt = build_prompt(PromptInput {
            plan: &plan,
            task: &only,
            done: &[],
            messages: &[],
            validation: &[],
            final_validation: &[],
            answers_review: false,
        });
        assert!(
            prompt.contains(
                "- Run a long command (a build, a test suite) in the foreground, with a timeout \
                 long enough for it to finish. Do not run it in the background, schedule a \
                 wake-up, or end your turn to wait while a command you need is still running."
            ),
            "{prompt}"
        );
    }
}
