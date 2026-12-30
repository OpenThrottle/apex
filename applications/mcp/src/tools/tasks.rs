//! Task tools: create_task, create_tasks, get_task, get_tasks_by_plan_id,
//! get_remaining_tasks_for_plan, get_next_task, list_tasks_by_category, update_task, delete_task,
//! reorder_plan_tasks.

use std::collections::HashSet;
use std::sync::Arc;

use ot_client::domain::{
    NewTask, Patch, PlanId, Task, TaskCaveats, TaskDraft, TaskId, TaskPatch, WorkStatus,
};
use ot_client::{Client, OtApiClient, TASK_BY_CATEGORY_DEFAULT, TASK_BY_CATEGORY_MAX};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{
    Field, Ignored, Outcome, Requirements, ToolDef, ToolError, ToolResult, id, is_not_found,
    non_blank, plan_id, pretty, status, status_list, to_json, tool, wrap,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    let statuses = status_list();
    vec![
        tool::<CreateTask, _, _>(
            "create_task",
            format!(
                "Create a new task in OpenThrottle. A headless loop builds the agent's prompt from \
                 `description` and `requirements` alone: the description says what to change and \
                 where (files, lines); each requirement is one checkable acceptance criterion \
                 (the exact item `screenshot` asks for a check in the running app). Requires planId and title; optional \
                 description, category, status (one of: {statuses}; uppercase; default: PENDING), \
                 requirements (a list of strings or any JSON values, kept as given; or a JSON string holding one), summary, assignee \
                 (e.g. GitHub username), sortOrder (execution order within plan; auto-assigned \
                 when omitted), wave (coarse concurrency layer >= 1; tasks sharing a wave may be \
                 worked concurrently; omit/null = unassigned, runs sequentially. Not consumed for \
                 execution yet.). project and projectId are accepted and ignored."
            ),
            create_task,
        ),
        tool::<CreateTasks, _, _>(
            "create_tasks",
            format!(
                "Create multiple tasks for a plan in one call. Each task's `description` and \
                 `requirements` become the agent's prompt in a headless loop: the description says \
                 what to change and where (files, lines); each requirement is one checkable \
                 acceptance criterion (the exact item `screenshot` asks for a check in the \
                 running app). Requires planId and tasks (array of \
                 objects with title; optional description, category, status (one of: {statuses}; \
                 uppercase), requirements, summary, assignee, sortOrder, wave). When sortOrder is \
                 omitted per item, tasks append after the plan max sortOrder (1000, 2000, ...) \
                 preserving array order. Explicit sortOrder per item is respected. wave (integer \
                 >= 1) groups a contiguous sortOrder run into a concurrency layer the author is \
                 asserting may run in parallel; omit/null leaves a task unassigned (sequential, in \
                 sortOrder position) - set it in this same call, since a second create_tasks pass \
                 cannot retrofit ids that did not exist yet. Not consumed for execution yet. \
                 Either all tasks are created or none (the daemon \
                 creates them in one transaction). Returns the created tasks."
            ),
            create_tasks,
        ),
        tool::<IdArgs, _, _>(
            "delete_task",
            "Delete a task by id. Returns whether a row was deleted.",
            delete_task,
        ),
        tool::<IdArgs, _, _>(
            "get_task",
            "Fetch a task by id (UUID). Returns the task row or not found.",
            get_task,
        ),
        tool::<PlanArgs, _, _>(
            "get_tasks_by_plan_id",
            "Fetch all tasks for a plan by plan id (UUID). Ordered by sortOrder ASC, then \
             createdAt ASC.",
            get_tasks_by_plan_id,
        ),
        tool::<PlanArgs, _, _>(
            "get_remaining_tasks_for_plan",
            "Fetch remaining tasks for a plan (status PENDING, IN_PROGRESS, BLOCKED). Ordered by \
             sortOrder ASC, then createdAt ASC. Use for \"What tasks remain for this plan?\".",
            get_remaining_tasks_for_plan,
        ),
        tool::<PlanArgs, _, _>(
            "get_next_task",
            "The one task to work next in a plan: the lowest IN_PROGRESS task, else the lowest \
             PENDING or QUEUED task (by sortOrder). Returns { task, remaining }: task is null \
             when nothing is open, remaining is the count of open tasks (PENDING, QUEUED, \
             IN_PROGRESS). A loop calls this at every task boundary instead of working from a \
             list it loaded earlier, because tasks can be added or reordered while a run is \
             going.",
            get_next_task,
        ),
        tool::<ListByCategory, _, _>(
            "list_tasks_by_category",
            "List tasks filtered by category (e.g. infra, documentation). Optional: planId \
             (UUID), status, limit (1-200, default 50). Returns tasks ordered by sortOrder ASC \
             within each plan, then createdAt ASC.",
            list_tasks_by_category,
        ),
        tool::<Reorder, _, _>(
            "reorder_plan_tasks",
            "Reorder tasks within a plan. Requires planId and taskIds (task UUIDs in desired \
             order). Listed tasks reorder among their own positions; unlisted tasks stay put. \
             Atomic. Prefer this over delete-and-recreate when fixing task execution order.",
            reorder_plan_tasks,
        ),
        tool::<UpdateTask, _, _>(
            "update_task",
            format!(
                "Update a task by id. Pass id and any of: title, description, status (one of: \
                 {statuses}; uppercase), category, assignee, requirements, summary, sortOrder \
                 (execution order within plan; gap-based insert e.g. 1500 between 1000 and \
                 2000), wave (coarse concurrency layer >= 1; null clears it back to unassigned; \
                 omit to leave unchanged. Not consumed for execution yet.). planId is accepted \
                 only when it is the task's own plan (apex does not move tasks between plans); \
                 project and projectId are accepted and ignored. Pass null to clear description, \
                 category, assignee or summary. caveats (the loop's notes, in the shape get_task \
                 returns: {{\"notVerified\": {{\"state\": \"items\", \"items\": [\"...\"]}}, \
                 \"decided\": {{\"state\": \"nothing\"}}, \"obstacles\": {{\"state\": \"notReported\"}}}}; \
                 a decided item is {{\"text\": \"...\", \"trust\": true|false}}) replaces the stored \
                 caveats whole, null clears them, omitting it leaves them; there is no per-heading \
                 edit, so pass every heading to keep."
            ),
            update_task,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanArgs {
    #[serde(alias = "id")]
    plan_id: String,
}

/// The fields a new task carries, as one item of `create_tasks`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TaskInput {
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    requirements: Option<Requirements>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    sort_order: Option<i64>,
    #[serde(default)]
    wave: Option<i64>,
    #[serde(default, rename = "project")]
    _project: Option<Ignored>,
    #[serde(default, rename = "projectId")]
    _project_id: Option<Ignored>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateTask {
    plan_id: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    requirements: Option<Requirements>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    sort_order: Option<i64>,
    #[serde(default)]
    wave: Option<i64>,
    #[serde(default, rename = "project")]
    _project: Option<Ignored>,
    #[serde(default, rename = "projectId")]
    _project_id: Option<Ignored>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateTasks {
    plan_id: String,
    tasks: Vec<TaskInput>,
}

/// A task input after validation.
struct Draft {
    new: NewTask,
    status: Option<WorkStatus>,
    summary: Option<String>,
}

fn draft(plan_id: PlanId, input: TaskInput) -> Result<Draft, ToolError> {
    if input.title.trim().is_empty() {
        return Err(ToolError::new("a task needs a title"));
    }
    if input.wave.is_some_and(|wave| wave < 1) {
        return Err(ToolError::new("a wave starts at 1"));
    }
    let status = non_blank(input.status).map(|s| status(&s)).transpose()?;
    Ok(Draft {
        new: NewTask {
            id: None,
            plan_id,
            title: input.title,
            description: input.description,
            category: input.category,
            sort_order: input.sort_order,
            assignee: non_blank(input.assignee),
            requirements: input.requirements.map(|r| r.0).unwrap_or_default(),
            wave: input.wave,
            parent_task_id: None,
            skill_slug: None,
        },
        status,
        summary: non_blank(input.summary),
    })
}

/// Create the task, then apply the fields a create cannot carry.
async fn create_one(client: &Client, draft: Draft) -> Result<Task, ToolError> {
    let mut task = client.task_create(draft.new).await?;
    let follow_up = TaskPatch {
        status: draft.status.filter(|status| *status != task.status),
        summary: draft.summary.map_or(Patch::Keep, Patch::Set),
        ..TaskPatch::default()
    };
    if follow_up != TaskPatch::default() {
        task = client.task_update(task.id, follow_up).await?;
    }
    Ok(task)
}

async fn create_task(shared: Arc<Shared>, args: CreateTask) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let input = TaskInput {
        title: args.title,
        description: args.description,
        category: args.category,
        status: args.status,
        requirements: args.requirements,
        summary: args.summary,
        assignee: args.assignee,
        sort_order: args.sort_order,
        wave: args.wave,
        _project: args._project,
        _project_id: args._project_id,
    };
    let draft = draft(plan_id, input)?;
    let client = shared.client().await?;
    let task = create_one(&client, draft).await?;
    Ok(Outcome::new(
        format!("Created task: {}\n{}", task.id, pretty(&task)),
        wrap("task", &task)?,
    ))
}

async fn create_tasks(shared: Arc<Shared>, args: CreateTasks) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    if args.tasks.is_empty() {
        return Err(ToolError::new("create_tasks: pass at least one task"));
    }
    let drafts = args
        .tasks
        .into_iter()
        .map(|input| draft(plan_id, input))
        .collect::<Result<Vec<_>, _>>()?;
    let client = shared.client().await?;
    if client.plan_get(plan_id).await?.is_none() {
        return Err(ToolError::new(format!("plan not found: {plan_id}")));
    }
    let created = client
        .task_create_many(
            drafts
                .into_iter()
                .map(|draft| TaskDraft {
                    task: draft.new,
                    status: draft.status,
                    summary: draft.summary,
                })
                .collect(),
        )
        .await
        .map_err(|err| ToolError::new(format!("create_tasks: nothing was created ({err})")))?;
    let lines: Vec<String> = created
        .iter()
        .map(|task| format!("{} {}", task.id, task.title))
        .collect();
    Ok(Outcome::new(
        format!("Created {} task(s):\n{}", created.len(), lines.join("\n")),
        json!({ "created": to_json(&created)? }),
    ))
}

async fn get_task(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let task_id: TaskId = id("id", &args.id)?;
    let task = shared
        .client()
        .await?
        .task_get(task_id)
        .await?
        .ok_or_else(|| ToolError::new(format!("task not found: {task_id}")))?;
    Ok(Outcome::new(
        format!("Task: {}\n{}", task.id, pretty(&task)),
        wrap("task", &task)?,
    ))
}

async fn delete_task(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let task_id: TaskId = id("id", &args.id)?;
    let deleted = match shared.client().await?.task_delete(task_id).await {
        Ok(()) => true,
        Err(err) if is_not_found(&err) => false,
        Err(err) => return Err(err.into()),
    };
    let text = if deleted {
        format!("Deleted task: {task_id}")
    } else {
        format!("Task not found or already deleted: {task_id}")
    };
    Ok(Outcome::new(text, json!({ "deleted": deleted })))
}

fn task_list(tasks: &[Task], empty: &str) -> Result<Outcome, ToolError> {
    let text = if tasks.is_empty() {
        empty.to_owned()
    } else {
        format!("Tasks ({}):\n{}", tasks.len(), pretty(&tasks))
    };
    Ok(Outcome::new(text, json!({ "tasks": to_json(&tasks)? })))
}

async fn get_tasks_by_plan_id(shared: Arc<Shared>, args: PlanArgs) -> ToolResult {
    let client = shared.client().await?;
    let plan_id = plan_id(&client, "planId", &args.plan_id).await?;
    let tasks = client.task_list_by_plan(plan_id).await?;
    task_list(&tasks, "No tasks for this plan.")
}

async fn get_remaining_tasks_for_plan(shared: Arc<Shared>, args: PlanArgs) -> ToolResult {
    let client = shared.client().await?;
    let plan_id = plan_id(&client, "planId", &args.plan_id).await?;
    let mut tasks = client.task_list_by_plan(plan_id).await?;
    tasks.retain(|task| {
        matches!(
            task.status,
            WorkStatus::Pending | WorkStatus::InProgress | WorkStatus::Blocked
        )
    });
    task_list(&tasks, "No remaining tasks for this plan.")
}

async fn get_next_task(shared: Arc<Shared>, args: PlanArgs) -> ToolResult {
    let client = shared.client().await?;
    let plan_id = plan_id(&client, "planId", &args.plan_id).await?;
    if client.plan_get(plan_id).await?.is_none() {
        return Err(ToolError::new(format!("plan not found: {plan_id}")));
    }
    let next = client.task_next(plan_id).await?;
    let text = match &next.task {
        Some(task) => format!("Next task ({} open):\n{}", next.open_count, pretty(task)),
        None => "No open task for this plan.".to_owned(),
    };
    Ok(Outcome::new(
        text,
        json!({ "task": to_json(&next.task)?, "remaining": next.open_count }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListByCategory {
    category: String,
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

async fn list_tasks_by_category(shared: Arc<Shared>, args: ListByCategory) -> ToolResult {
    let wanted = non_blank(args.status).map(|s| status(&s)).transpose()?;
    let plan_id = args
        .plan_id
        .map(|plan_id| id::<PlanId>("planId", &plan_id))
        .transpose()?;
    let limit = args.limit.map(|n| {
        u32::try_from(n.clamp(1, i64::from(TASK_BY_CATEGORY_MAX)))
            .unwrap_or(TASK_BY_CATEGORY_DEFAULT)
    });
    let tasks = shared
        .client()
        .await?
        .task_list_by_category(args.category.clone(), plan_id, wanted, limit)
        .await?;
    task_list(&tasks, &format!("No tasks in category {}.", args.category))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reorder {
    plan_id: String,
    task_ids: Vec<String>,
}

async fn reorder_plan_tasks(shared: Arc<Shared>, args: Reorder) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let listed = args
        .task_ids
        .iter()
        .map(|task_id| id::<TaskId>("taskIds", task_id))
        .collect::<Result<Vec<_>, _>>()?;
    let client = shared.client().await?;
    let current = client.task_list_by_plan(plan_id).await?;
    let in_plan: HashSet<TaskId> = current.iter().map(|task| task.id).collect();
    let mut seen = HashSet::new();
    for task_id in &listed {
        if !in_plan.contains(task_id) {
            return Err(ToolError::new(format!(
                "task {task_id} is not a task of plan {plan_id}"
            )));
        }
        if !seen.insert(*task_id) {
            return Err(ToolError::new(format!("task {task_id} is listed twice")));
        }
    }
    // The listed tasks take the positions the listed tasks held, in the order given; the rest
    // stay where they are.
    let mut order: Vec<TaskId> = current.iter().map(|task| task.id).collect();
    let mut fill = listed.iter();
    for slot in &mut order {
        if seen.contains(slot)
            && let Some(next) = fill.next()
        {
            *slot = *next;
        }
    }
    let tasks = client.task_reorder(plan_id, order).await?;
    Ok(Outcome::new(
        format!("Reordered {} task(s):\n{}", listed.len(), pretty(&tasks)),
        json!({ "tasks": to_json(&tasks)? }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateTask {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Field<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    category: Field<String>,
    #[serde(default)]
    assignee: Field<String>,
    #[serde(default)]
    requirements: Option<Requirements>,
    #[serde(default)]
    summary: Field<String>,
    #[serde(default)]
    sort_order: Option<i64>,
    #[serde(default)]
    wave: Field<i64>,
    /// Checked by `update_task`, so a malformed object's error names the field.
    #[serde(default)]
    caveats: Field<Value>,
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default, rename = "project")]
    _project: Option<Ignored>,
    #[serde(default, rename = "projectId")]
    _project_id: Option<Ignored>,
}

async fn update_task(shared: Arc<Shared>, args: UpdateTask) -> ToolResult {
    let task_id: TaskId = id("id", &args.id)?;
    let client = shared.client().await?;
    if let Some(plan_id) = non_blank(args.plan_id) {
        let plan_id: PlanId = id("planId", &plan_id)?;
        let task = client
            .task_get(task_id)
            .await?
            .ok_or_else(|| ToolError::new(format!("task not found: {task_id}")))?;
        if task.plan_id != plan_id {
            return Err(ToolError::new(
                "apex does not move a task to another plan: create it in the target plan instead",
            ));
        }
    }
    let wave = args.wave.into_patch();
    if let Patch::Set(wave) = wave
        && wave < 1
    {
        return Err(ToolError::new("a wave starts at 1"));
    }
    let caveats = match args.caveats {
        Field::Absent => Patch::Keep,
        Field::Null => Patch::Clear,
        Field::Value(value) => Patch::Set(
            serde_json::from_value::<TaskCaveats>(value)
                .map_err(|err| ToolError::new(format!("caveats is not valid: {err}")))?,
        ),
    };
    let patch = TaskPatch {
        title: non_blank(args.title),
        category: args.category.into_patch(),
        description: args.description.into_patch(),
        status: non_blank(args.status).map(|s| status(&s)).transpose()?,
        summary: args.summary.into_patch(),
        sort_order: args.sort_order,
        assignee: args.assignee.into_patch(),
        requirements: args.requirements.map(|r| r.0),
        wave,
        parent_task_id: Patch::Keep,
        skill_slug: Patch::Keep,
        caveats,
    };
    let task = client.task_update(task_id, patch).await?;
    Ok(Outcome::new(
        format!("Updated task: {}\n{}", task.id, pretty(&task)),
        wrap("task", &task)?,
    ))
}
