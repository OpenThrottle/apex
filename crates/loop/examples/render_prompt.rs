//! Print the prompt a loop gives an agent for one task, from a JSON description on stdin. The agent
//! evals (`evals/`) use it, so an eval always runs the prompt `build_prompt` writes today.

use std::io::Read as _;

use anyhow::Context as _;
use ot_loop::{PromptInput, PromptVerify, build_prompt};
use ot_store::domain::{Plan, PlanId, Task, TaskId, UnixMillis, WorkStatus};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    plan_title: String,
    #[serde(default)]
    plan_description: Option<String>,
    task: TaskInput,
    #[serde(default)]
    done: Vec<TaskInput>,
    #[serde(default)]
    validation: Vec<String>,
    #[serde(default)]
    final_validation: Vec<String>,
    #[serde(default)]
    verify_commands: Vec<String>,
    #[serde(default)]
    verify_about: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskInput {
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    requirements: Vec<String>,
}

fn task(plan: PlanId, input: &TaskInput) -> Task {
    Task {
        id: TaskId::new_v7(),
        plan_id: plan,
        title: input.title.clone(),
        description: input.description.clone(),
        category: None,
        status: WorkStatus::InProgress,
        summary: input.summary.clone(),
        sort_order: 0,
        created_at: UnixMillis(0),
        updated_at: UnixMillis(0),
        completed_at: None,
        assignee: None,
        requirements: input
            .requirements
            .iter()
            .map(|requirement| requirement.as_str().into())
            .collect(),
        wave: None,
        parent_task_id: None,
        skill_slug: None,
        review: None,
        caveats: None,
    }
}

fn main() -> anyhow::Result<()> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context("read stdin")?;
    let input: Input = serde_json::from_str(&text).context("parse the prompt description")?;
    let plan = Plan {
        id: PlanId::new_v7(),
        title: input.plan_title,
        description: input.plan_description,
        status: WorkStatus::InProgress,
        author: "eval".to_owned(),
        category: "feature".to_owned(),
        summary: None,
        created_at: UnixMillis(0),
        updated_at: UnixMillis(0),
        completed_at: None,
        assignee: None,
        run_config: None,
        job_run_hooks: None,
        repository_id: None,
        project_id: None,
    };
    let done: Vec<Task> = input.done.iter().map(|done| task(plan.id, done)).collect();
    let current = task(plan.id, &input.task);
    print!(
        "{}",
        build_prompt(PromptInput {
            plan: &plan,
            context: &[],
            task: &current,
            done: &done,
            messages: &[],
            validation: &input.validation,
            final_validation: &input.final_validation,
            answers_review: false,
            verify: (!input.verify_commands.is_empty()).then_some(PromptVerify {
                commands: &input.verify_commands,
                about: &input.verify_about,
            }),
        })
    );
    Ok(())
}
