//! What a child chat bound to an OT task is told (plan 01a28c49): the task itself, so it needs no
//! MCP call (the Grok and Antigravity drivers take none), and the reply rules, always.

use std::fmt::Write as _;

use ot_store::domain::{BLOCKED_RULE, CAVEATS_RULE, Task, requirement_text};

/// The first prompt of a child that works `task` of the plan titled `plan_title`: the task's title,
/// description and acceptance criteria, then the caller's `extra` instructions when given, then the
/// reply rules. `extra` adds to the rules and never replaces them.
pub fn task_brief(plan_title: &str, task: &Task, extra: &str) -> String {
    let mut brief = format!(
        "Work this OpenThrottle task to completion.\n\n# Plan\n{}\n\n# Task\n{}\n",
        plan_title.trim(),
        task.title.trim()
    );
    if let Some(description) = task.description.as_deref().map(str::trim)
        && !description.is_empty()
    {
        let _ = write!(brief, "\n{description}\n");
    }
    let requirements: Vec<String> = task
        .requirements
        .iter()
        .map(|requirement| requirement_text(requirement).trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect();
    if !requirements.is_empty() {
        brief.push_str("\n# Acceptance criteria\n");
        for requirement in requirements {
            let _ = writeln!(brief, "- {requirement}");
        }
    }
    let extra = extra.trim();
    if !extra.is_empty() {
        let _ = write!(brief, "\n# Added instructions\n{extra}\n");
    }
    let _ = write!(
        brief,
        "\n# Reply\nWhen you are done, reply with one short paragraph saying what changed. \
         {BLOCKED_RULE} {CAVEATS_RULE}\n"
    );
    brief
}

/// The system prompt of a child bound to a task, handed to it by another agent.
pub(crate) fn delegated_system_prompt(
    plan_title: &str,
    plan_id: impl std::fmt::Display,
    task_title: &str,
    task_id: impl std::fmt::Display,
) -> String {
    format!(
        "You were handed this OpenThrottle task by another agent, not by the user: {task_title} \
         (id {task_id}), of the plan {plan_title} (id {plan_id}). Your first prompt carries the \
         task; do it, and answer in the form it asks for. Read and change plans and tasks with \
         the OpenThrottle MCP tools (ot-mcp) when you have them."
    )
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{PlanId, TaskId, UnixMillis, WorkStatus};

    use super::*;

    fn task() -> Task {
        Task {
            id: TaskId::new_v7(),
            plan_id: PlanId::new_v7(),
            title: "Fix the flake".into(),
            description: Some("The retry test fails one run in ten.".into()),
            category: None,
            status: WorkStatus::Pending,
            summary: None,
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            completed_at: None,
            assignee: None,
            requirements: vec!["it passes 50 runs".into()],
            wave: None,
            parent_task_id: None,
            skill_slug: None,
            review: None,
            caveats: None,
        }
    }

    #[test]
    fn the_brief_carries_the_task_and_the_reply_rules() {
        let plain = task_brief("Plan A", &task(), "  ");
        assert!(plain.contains("Plan A"));
        assert!(plain.contains("Fix the flake"));
        assert!(plain.contains("one run in ten"));
        assert!(plain.contains("- it passes 50 runs"));
        assert!(plain.contains("one short paragraph"));
        assert!(plain.contains(BLOCKED_RULE));
        assert!(plain.contains(CAVEATS_RULE));
        assert!(!plain.contains("Added instructions"));
    }

    #[test]
    fn a_callers_prompt_is_added_to_the_rules_not_instead() {
        let told = task_brief("Plan A", &task(), "Only touch the test file.");
        assert!(told.contains("# Added instructions\nOnly touch the test file."));
        assert!(told.contains(BLOCKED_RULE));
        assert!(told.contains(CAVEATS_RULE));
    }

    #[test]
    fn a_delegated_childs_system_prompt_says_another_agent_handed_it_the_task() {
        let told = delegated_system_prompt("Plan A", "p1", "Fix the flake", "t1");
        assert!(told.contains("handed this OpenThrottle task by another agent"));
        assert!(!told.contains("looking at"));
    }
}
