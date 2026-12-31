//! Project tools: list_projects, get_project, create_project, update_project, add_plan_to_project,
//! remove_plan_from_project, get_project_plans (ADR-25). Avatars are a UI job and stay out.

use std::collections::HashMap;
use std::sync::Arc;

use ot_client::domain::{
    Abbreviation, NewProject, Patch, PlanId, PlanPatch, Project, ProjectColor, ProjectId,
    ProjectPatch, Repository,
};
use ot_client::{Client, OtApiClient, ProjectSummary};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{
    Field, Outcome, ToolDef, ToolError, ToolResult, id, non_blank, pretty, to_json, tool,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<ProjectArgs, _, _>(
            "add_plan_to_project",
            "Add a plan to a project. Requires planId and projectId. A plan belongs to at most one \
             project: one already in another project moves to this one. Idempotent for a plan \
             already in the project. Fails when the plan or project does not exist, or when the \
             plan's own repository is not one of the project's repositories \
             (REPOSITORY_NOT_IN_PROJECT: add that repository to the project, or change the plan's \
             repository, first). Returns the plan.",
            add_plan_to_project,
        ),
        tool::<CreateProject, _, _>(
            "create_project",
            "Create a project (a group of repositories that plans belong to) with a name and an \
             optional description. Names are not unique: call list_projects first so you do not \
             create a duplicate. The color is picked automatically from the palette unless you \
             pass one (#RRGGBB), and the abbreviation (1-3 uppercase letters or digits) is \
             derived from the name unless you pass one. Returns the project; file plans with \
             add_plan_to_project. Avatars are set in the app, not here.",
            create_project,
        ),
        tool::<IdArgs, _, _>(
            "get_project",
            "Fetch one project by id: name, description, abbreviation (the effective one), color, \
             avatarVersion, planCount, linked repositories and timestamps. Errors when the project \
             does not exist. For its plans, use get_project_plans.",
            get_project,
        ),
        tool::<ProjectPlansArgs, _, _>(
            "get_project_plans",
            "List the plans of a project by projectId, newest first. Returns every plan (all pages \
             are read), each with its tasks as { id, status } in run order, and totalCount. Errors \
             when the project does not exist.",
            get_project_plans,
        ),
        tool::<ListProjects, _, _>(
            "list_projects",
            "List projects, pinned ones first, then newest first. Optional name filters by \
             case-insensitive substring. Archived projects are left out unless includeArchived is \
             true; look there too before you create a project that may already exist. Each has id, name, description, abbreviation (the effective one), color, \
             avatarVersion, planCount, pinnedAt and archivedAt (null when it is not) and \
             repositories (id, name, normalizedRemoteUrl). Resolve a \
             project by name, then pass its id as projectId to create_plan, update_plan or \
             add_plan_to_project.",
            list_projects,
        ),
        tool::<RemovePlan, _, _>(
            "remove_plan_from_project",
            "Remove a plan from its project, by planId. The project's repositories stay linked. A \
             plan with no project is returned unchanged. Returns the plan.",
            remove_plan_from_project,
        ),
        tool::<UpdateProject, _, _>(
            "update_project",
            "Update a project by id. Pass id and any of: name, description (null clears it), \
             abbreviation (1-3 uppercase letters or digits; null un-pins it so it is derived from \
             the name again), color (#RRGGBB), pinned (true puts it first in every list and \
             picker, false unpins it), archived (true hides it from lists and pickers, false \
             brings it back; its plans, threads, settings and repositories stay and its automations \
             keep running). Omitted fields are left unchanged. Errors when the project does not \
             exist. Avatars are set in the app, not here.",
            update_project,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

/// A project as the tools return it: v1's fields plus apex's badge (ADR-25). The abbreviation is
/// the effective one (pinned, else derived); `isFavorite` and sort order are v1-only.
fn project_json(
    project: &Project,
    plan_count: u32,
    repositories: &[Repository],
) -> Result<Value, ToolError> {
    Ok(json!({
        "id": project.id,
        "name": project.name,
        "description": project.description,
        "abbreviation": project.effective_abbreviation(),
        "abbreviationPinned": project.abbreviation.is_some(),
        "color": project.color,
        "avatarVersion": project.avatar_version,
        "planCount": plan_count,
        "repositories": repositories
            .iter()
            .map(|repository| json!({
                "id": repository.id,
                "name": repository.name,
                "normalizedRemoteUrl": repository.remote_url,
            }))
            .collect::<Vec<_>>(),
        "pinnedAt": to_json(&project.pinned_at)?,
        "archivedAt": to_json(&project.archived_at)?,
        "createdAt": to_json(&project.created_at)?,
        "updatedAt": to_json(&project.updated_at)?,
    }))
}

/// A summary with its repositories resolved, archived ones included (a link outlives archiving).
async fn summary_json(client: &Client, summary: &ProjectSummary) -> Result<Value, ToolError> {
    let known = client.repository_list(Some(true)).await?;
    summary_json_with(&known, summary)
}

fn summary_json_with(known: &[Repository], summary: &ProjectSummary) -> Result<Value, ToolError> {
    let by_id: HashMap<_, _> = known.iter().map(|r| (r.id, r)).collect();
    let linked: Vec<Repository> = summary
        .repository_ids
        .iter()
        .filter_map(|id| by_id.get(id).map(|r| (*r).clone()))
        .collect();
    project_json(&summary.project, summary.plan_count, &linked)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListProjects {
    /// Case-insensitive substring of the project name.
    #[serde(default)]
    name: Option<String>,
    /// List archived projects too (default false).
    #[serde(default)]
    include_archived: Option<bool>,
}

async fn list_projects(shared: Arc<Shared>, args: ListProjects) -> ToolResult {
    let client = shared.client().await?;
    let needle = non_blank(args.name).map(|name| name.trim().to_lowercase());
    let mut summaries = client.project_list(args.include_archived).await?;
    summaries.retain(|summary| {
        needle
            .as_ref()
            .is_none_or(|needle| summary.project.name.to_lowercase().contains(needle))
    });
    // Pinned first, then newest first, as v1 lists them (ties keep the daemon's order).
    summaries.sort_by_key(|summary| {
        (
            summary.project.pinned_at.is_none(),
            std::cmp::Reverse(summary.project.created_at),
        )
    });
    let known = client.repository_list(Some(true)).await?;
    let projects = summaries
        .iter()
        .map(|summary| summary_json_with(&known, summary))
        .collect::<Result<Vec<_>, _>>()?;
    let filter = needle
        .as_ref()
        .map_or_else(String::new, |needle| format!(" matching \"{needle}\""));
    let text = format!(
        "Projects{filter} ({}):\n{}",
        projects.len(),
        pretty(&projects)
    );
    Ok(Outcome::new(text, json!({ "projects": projects })))
}

async fn get_project(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let project_id: ProjectId = id("id", &args.id)?;
    let client = shared.client().await?;
    let summary = found(&client, project_id).await?;
    let project = summary_json(&client, &summary).await?;
    Ok(Outcome::new(
        format!(
            "Project: {} ({})\n{}",
            summary.project.name,
            summary.project.id,
            pretty(&project)
        ),
        json!({ "project": project }),
    ))
}

pub(super) async fn found(
    client: &Client,
    project_id: ProjectId,
) -> Result<ProjectSummary, ToolError> {
    client
        .project_get(project_id)
        .await?
        .ok_or_else(|| ToolError::new(format!("project not found: {project_id}")))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateProject {
    name: String,
    #[serde(default)]
    description: Option<String>,
    /// 1-3 uppercase letters or digits; derived from the name when omitted.
    #[serde(default)]
    abbreviation: Option<String>,
    /// `#RRGGBB`; picked from the palette when omitted.
    #[serde(default)]
    color: Option<String>,
}

fn parse_abbreviation(text: &str) -> Result<Abbreviation, ToolError> {
    text.trim()
        .parse()
        .map_err(|err| ToolError::new(format!("abbreviation: {err}")))
}

fn parse_color(text: &str) -> Result<ProjectColor, ToolError> {
    text.trim()
        .parse()
        .map_err(|err| ToolError::new(format!("color: {err}")))
}

async fn create_project(shared: Arc<Shared>, args: CreateProject) -> ToolResult {
    if args.name.trim().is_empty() {
        return Err(ToolError::new("a project needs a name"));
    }
    let new = NewProject {
        id: None,
        name: args.name,
        description: non_blank(args.description),
        abbreviation: non_blank(args.abbreviation)
            .map(|text| parse_abbreviation(&text))
            .transpose()?,
        color: non_blank(args.color)
            .map(|text| parse_color(&text))
            .transpose()?,
    };
    let client = shared.client().await?;
    let summary = client.project_create(new).await?;
    let project = summary_json(&client, &summary).await?;
    Ok(Outcome::new(
        format!(
            "Created project: {} ({})\n{}",
            summary.project.name,
            summary.project.id,
            pretty(&project)
        ),
        json!({ "project": project }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateProject {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Field<String>,
    #[serde(default)]
    abbreviation: Field<String>,
    #[serde(default)]
    color: Option<String>,
    /// Pin the project, or unpin it.
    #[serde(default)]
    pinned: Option<bool>,
    /// Archive the project, or bring it back.
    #[serde(default)]
    archived: Option<bool>,
}

async fn update_project(shared: Arc<Shared>, args: UpdateProject) -> ToolResult {
    let project_id: ProjectId = id("id", &args.id)?;
    let abbreviation = match args.abbreviation {
        Field::Absent => Patch::Keep,
        Field::Null => Patch::Clear,
        Field::Value(text) => Patch::Set(parse_abbreviation(&text)?),
    };
    let patch = ProjectPatch {
        name: non_blank(args.name),
        description: args.description.into_patch(),
        abbreviation,
        color: non_blank(args.color)
            .map(|text| parse_color(&text))
            .transpose()?,
        ..ProjectPatch::default()
    };
    let client = shared.client().await?;
    // A call that only pins or archives leaves the rest of the project as it is.
    let mut summary = if patch == ProjectPatch::default() {
        found(&client, project_id).await?
    } else {
        client.project_update(project_id, patch).await?
    };
    match args.pinned {
        Some(true) => summary = client.project_pin(project_id).await?,
        Some(false) => summary = client.project_unpin(project_id).await?,
        None => {}
    }
    match args.archived {
        Some(true) => summary = client.project_archive(project_id).await?,
        Some(false) => summary = client.project_unarchive(project_id).await?,
        None => {}
    }
    let project = summary_json(&client, &summary).await?;
    Ok(Outcome::new(
        format!(
            "Updated project: {} ({})\n{}",
            summary.project.name,
            summary.project.id,
            pretty(&project)
        ),
        json!({ "project": project }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectArgs {
    plan_id: String,
    project_id: String,
}

async fn add_plan_to_project(shared: Arc<Shared>, args: ProjectArgs) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let project_id: ProjectId = id("projectId", &args.project_id)?;
    let client = shared.client().await?;
    // The daemon would also refuse an unknown project; naming it here is clearer.
    let summary = found(&client, project_id).await?;
    let plan = client
        .plan_update(
            plan_id,
            PlanPatch {
                project_id: Patch::Set(project_id),
                ..PlanPatch::default()
            },
        )
        .await?;
    Ok(Outcome::new(
        format!(
            "Added plan {} to project {} ({})\n{}",
            plan.id,
            summary.project.name,
            project_id,
            pretty(&plan)
        ),
        json!({ "plan": to_json(&plan)? }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemovePlan {
    plan_id: String,
}

async fn remove_plan_from_project(shared: Arc<Shared>, args: RemovePlan) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let plan = shared
        .client()
        .await?
        .plan_update(
            plan_id,
            PlanPatch {
                project_id: Patch::Clear,
                ..PlanPatch::default()
            },
        )
        .await?;
    Ok(Outcome::new(
        format!(
            "Removed plan {} from its project\n{}",
            plan.id,
            pretty(&plan)
        ),
        json!({ "plan": to_json(&plan)? }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectPlansArgs {
    project_id: String,
}

async fn get_project_plans(shared: Arc<Shared>, args: ProjectPlansArgs) -> ToolResult {
    let project_id: ProjectId = id("projectId", &args.project_id)?;
    let client = shared.client().await?;
    found(&client, project_id).await?;
    let mut items = Vec::new();
    let mut after = None;
    loop {
        let page = client
            .plan_page(
                after,
                Some(ot_client::PLAN_PAGE_MAX),
                None,
                Some(project_id),
                None,
                None,
                None,
                None,
            )
            .await?;
        items.extend(page.page.items);
        match page.page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    let plans: Vec<Value> = items
        .iter()
        .map(|item| {
            let mut value = to_json(&item.plan)?;
            if let Value::Object(map) = &mut value {
                let tasks: Vec<Value> = item
                    .tasks
                    .iter()
                    .map(|(id, status)| json!({ "id": id, "status": status }))
                    .collect();
                map.insert("tasks".to_owned(), Value::Array(tasks));
            }
            Ok(value)
        })
        .collect::<Result<_, ToolError>>()?;
    let total = plans.len();
    let text = if plans.is_empty() {
        format!("Project {project_id} has no plans.")
    } else {
        format!(
            "Plans in project {project_id} ({total}):\n{}",
            pretty(&plans)
        )
    };
    Ok(Outcome::new(
        text,
        json!({ "plans": plans, "totalCount": total }),
    ))
}
