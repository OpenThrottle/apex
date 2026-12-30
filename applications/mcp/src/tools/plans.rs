//! Plan tools: create_plan, create_plans, get_plan, list_plans_by_status, update_plan,
//! delete_plan, link_plan_issue.

use std::sync::Arc;

use ot_client::domain::{
    NewPlan, NewPlanTag, Patch, Plan, PlanDraft, PlanId, PlanPatch, PlanSort, ProjectId,
    WorkStatus, check_tag,
};
use ot_client::{Client, OtApiClient, PLAN_PAGE_MAX};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{
    Field, Ignored, Outcome, StringList, ToolDef, ToolError, ToolResult, id, is_not_found,
    json_text, non_blank, opt_id, plan_id, pretty, status, status_list, to_json, tool, wrap,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    let statuses = status_list();
    let workspace = "On stdio, the folder you are working in is sent automatically as workspacePath \
        and resolved to the repository behind it (one of your registered checkouts), so the plan \
        opens pre-selected in its repository: you do NOT need to pass it. Pass workspacePath to \
        name a different absolute path, or an empty string to opt out. It is only ever a hint: it \
        is resolved against your registered checkouts and ignored when nothing matches, and it \
        never overrides a repository already named in runConfigJson.workspace.repositoryId.";
    vec![
        tool::<PlanInput, _, _>(
            "create_plan",
            format!(
                "Create a plan in OpenThrottle. Required: title, category. Give author (a GitHub \
                 username; leave it out to use $GITHUB_USER, else the newest plan's author). Optional: description, status (one \
                 of: {statuses}; uppercase), assignee, summary, runConfigJson, workspacePath, tags, \
                 projectId (UUID: the project the plan belongs to; resolve a name with \
                 list_projects; the plan's repository must be one of the project's, and a \
                 workspace-derived repository that is not one is dropped; the legacy project name \
                 argument is accepted and ignored). Optional id (UUID) makes the create idempotent. tags are \
                 kebab-case slugs (e.g. \"follow-up\") attached with the plan; a tag that is \
                 not kebab-case comes back in tagFailures and the plan is still created without \
                 it. The result lists the attached tags in tags. {workspace}"
            ),
            create_plan,
        ),
        tool::<CreatePlans, _, _>(
            "create_plans",
            format!(
                "Create multiple plans in OpenThrottle in one call. Pass plans (array of objects, \
                 each with title and category; optional author (as in create_plan), \
                 description, status (one of: {statuses}; uppercase), assignee, summary, \
                 runConfigJson, workspacePath, projectId, tags (kebab-case slugs, as in \
                 create_plan)). Either \
                 all plans are created or none (the daemon creates them, and their tags, in one \
                 transaction). Returns the created plans (each with its tags), totalCount and \
                 tagFailures (tags that are not kebab-case, dropped). {workspace}"
            ),
            create_plans,
        ),
        tool::<IdArgs, _, _>(
            "delete_plan",
            "Delete a plan by id, with its tasks, runs, sessions, output and messages. Returns \
             whether a row was deleted.",
            delete_plan,
        ),
        tool::<IdArgs, _, _>(
            "get_plan",
            "Fetch a plan by id: the UUID, or its first 8 or more characters as branch names carry \
             it (01a2bf50). Returns the plan row, including its tags (tag, dimension, source), or \
             not found.",
            get_plan,
        ),
        tool::<LinkPlanIssue, _, _>(
            "link_plan_issue",
            "Link an issue to a plan, so the plan shows as linked work on the issue. Pass planId \
             (UUID) and issue: its key (42, #42, ENG-42) or its URL on the tracker. The issue is \
             read from the tracker of the plan's repository (its own, else its project's only \
             one); a plan with no repository is refused. Linking again refreshes the stored title \
             and URL. Nothing is written back to the tracker. Returns the plan's linked issues.",
            link_plan_issue,
        ),
        tool::<ListPlans, _, _>(
            "list_plans_by_status",
            format!(
                "List plans in OpenThrottle by status. Valid statuses (uppercase): {statuses}. \
                 Pass statuses (e.g. [\"IN_PROGRESS\",\"PENDING\"]); an empty array or \"all\" means \
                 no status filter. Unknown values are rejected with the valid set. Optional: \
                 limit (default 50, at most 500) / offset, assignees, titleSubstring, sortBy \
                 (createdAt, updatedAt, title or status; default createdAt) with sortOrder (asc \
                 or desc; default desc). projectId keeps only the plans of that project (the legacy project \
                 name argument is accepted and ignored). Use for \
                 /openthrottle/pending or list by status."
            ),
            list_plans,
        ),
        tool::<UpdatePlan, _, _>(
            "update_plan",
            format!(
                "Update a plan by id. Pass id and any of: title, description, status (one of: \
                 {statuses}; uppercase), author, assignee, category, summary, jobRunHooksJson, \
                 runConfigJson, projectId (UUID: moves the plan to that project; null removes it \
                 from its project; the plan's repository must be one of the project's; the \
                 legacy project name argument is accepted and ignored). COMPLETED is \
                 refused while any task is unresolved (BLOCKED, IN_PROGRESS, PENDING, or QUEUED) \
                 - set BLOCKED instead when a task is BLOCKED. jobRunHooksJson and runConfigJson \
                 replace the whole stored value, so read the current one back from get_plan first \
                 and merge - a partial object silently drops the keys you omitted. Pass null to \
                 clear description, summary, assignee, jobRunHooksJson or runConfigJson; omit to \
                 leave unchanged."
            ),
            update_plan,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    #[serde(alias = "planId")]
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanInput {
    #[serde(default)]
    id: Option<String>,
    title: String,
    category: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    run_config_json: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
    #[serde(default, rename = "project")]
    _project: Option<Ignored>,
    #[serde(default)]
    project_id: Option<String>,
    /// Kebab-case slugs, attached with the plan.
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreatePlans {
    plans: Vec<PlanInput>,
}

/// A plan input after validation: nothing in it can fail on the daemon for a reason we can see.
struct Prepared {
    new: NewPlan,
    status: Option<WorkStatus>,
    summary: Option<String>,
    existing: Option<PlanId>,
    /// The tags that are not valid slugs, with why (the valid ones ride in `new.tags`).
    tag_failures: Vec<(String, String)>,
}

/// Split `tags` into the valid ones (trimmed, once each) and the invalid ones with the reason.
fn split_tags(tags: Vec<String>) -> (Vec<String>, Vec<(String, String)>) {
    let mut valid: Vec<String> = Vec::new();
    let mut failures = Vec::new();
    for tag in tags {
        let trimmed = tag.trim();
        match check_tag(trimmed) {
            Ok(()) if valid.iter().any(|seen| seen == trimmed) => {}
            Ok(()) => valid.push(trimmed.to_owned()),
            Err(err) => failures.push((tag, err.to_string())),
        }
    }
    (valid, failures)
}

fn tag_failure_json(failures: &[(String, String)]) -> Vec<Value> {
    failures
        .iter()
        .map(|(tag, reason)| json!({ "tag": tag, "reason": reason }))
        .collect()
}

/// A plan as JSON with its tags (`tag`, `dimension`, `source`) under `tags`, as v1 returns it.
async fn plan_json(client: &Client, plan: &Plan) -> Result<Value, ToolError> {
    let tags = client.plan_tags(plan.id).await?;
    let mut value = to_json(plan)?;
    if let Value::Object(map) = &mut value {
        map.insert("tags".to_owned(), to_json(&tags)?);
    }
    Ok(value)
}

fn github_user() -> Option<String> {
    non_blank(std::env::var("GITHUB_USER").ok())
}

/// The author of a plan whose input names none and with no `GITHUB_USER`: whoever wrote the newest
/// plan. A daemon has one user, so that is the same person.
async fn usual_author(client: &Client) -> Result<Option<String>, ToolError> {
    let newest = client
        .plan_page(None, Some(1), None, None, None, None, None, None)
        .await?;
    Ok(newest
        .page
        .items
        .into_iter()
        .next()
        .and_then(|item| non_blank(Some(item.plan.author))))
}

/// [`usual_author`], asked for only when one of `inputs` needs it.
async fn author_for(client: &Client, inputs: &[&PlanInput]) -> Result<Option<String>, ToolError> {
    let named = |input: &&PlanInput| non_blank(input.author.clone()).is_some();
    if github_user().is_some() || inputs.iter().all(named) {
        return Ok(None);
    }
    usual_author(client).await
}

fn prepare(input: PlanInput, usual: Option<String>) -> Result<Prepared, ToolError> {
    if input.title.trim().is_empty() {
        return Err(ToolError::new("a plan needs a title"));
    }
    if input.category.trim().is_empty() {
        return Err(ToolError::new("a plan needs a category"));
    }
    let author = non_blank(input.author)
        .or_else(github_user)
        .or(usual)
        .ok_or_else(|| {
            ToolError::new(
                "a plan needs an author (a GitHub username) and there is no earlier plan to take \
                 one from: pass author, for example what `gh api user -q .login` prints",
            )
        })?;
    let status = non_blank(input.status).map(|s| status(&s)).transpose()?;
    let run_config = non_blank(input.run_config_json)
        .map(|text| json_text("runConfigJson", &text))
        .transpose()?;
    let existing: Option<PlanId> = opt_id("id", input.id.as_deref())?;
    let project_id: Option<ProjectId> =
        opt_id("projectId", non_blank(input.project_id).as_deref())?;
    let (tags, tag_failures) = split_tags(input.tags);
    Ok(Prepared {
        new: NewPlan {
            id: existing,
            title: input.title,
            description: input.description,
            author,
            category: input.category,
            assignee: non_blank(input.assignee).or_else(github_user),
            run_config,
            job_run_hooks: None,
            repository_id: None,
            project_id,
            tags: tags.iter().map(NewPlanTag::new).collect(),
        },
        status,
        summary: non_blank(input.summary),
        existing,
        tag_failures,
    })
}

/// The repository behind `workspace_path` (default: the folder the agent works in), when it is
/// inside a registered checkout. Never an error: it is a hint.
async fn workspace_repository(
    shared: &Shared,
    client: &Client,
    workspace_path: Option<&str>,
) -> Option<String> {
    let path = match workspace_path {
        Some("") => return None,
        Some(path) => path.to_owned(),
        None => shared.cwd()?.to_string_lossy().into_owned(),
    };
    client
        .checkout_resolve(path)
        .await
        .ok()
        .flatten()
        .map(|resolved| resolved.repository.id.to_string())
}

/// The repository a run config names, when it does: that always wins.
fn configured_repository(run_config: Option<&Value>) -> Option<String> {
    run_config?
        .pointer("/workspace/repositoryId")?
        .as_str()
        .map(str::to_owned)
}

/// The repository a new plan opens in: the one its run config names, else the one behind the
/// workspace path.
async fn resolve_repository(
    shared: &Shared,
    client: &Client,
    prepared: &Prepared,
    workspace_path: Option<String>,
) -> Option<String> {
    if let Some(repository) = configured_repository(prepared.new.run_config.as_ref()) {
        return Some(repository);
    }
    let hint = workspace_repository(shared, client, workspace_path.as_deref()).await?;
    // The folder is only a hint: it must not make a plan in a project the folder's repository is
    // not part of fail.
    if let Some(project_id) = prepared.new.project_id {
        let summary = client.project_get(project_id).await.ok().flatten()?;
        if !summary
            .repository_ids
            .iter()
            .any(|linked| linked.to_string() == hint)
        {
            return None;
        }
    }
    Some(hint)
}

/// Create the plan (idempotent on `id`), then apply the fields a create cannot carry.
async fn create_one(
    shared: &Shared,
    client: &Client,
    workspace_path: Option<&str>,
    mut prepared: Prepared,
) -> Result<(Plan, bool), ToolError> {
    if let Some(existing) = prepared.existing
        && let Some(plan) = client.plan_get(existing).await?
    {
        return Ok((plan, false));
    }
    prepared.new.repository_id =
        resolve_repository(shared, client, &prepared, workspace_path.map(str::to_owned)).await;
    let mut plan = client.plan_create(prepared.new).await?;
    let follow_up = PlanPatch {
        status: prepared.status.filter(|status| *status != plan.status),
        summary: prepared.summary.map_or(Patch::Keep, Patch::Set),
        ..PlanPatch::default()
    };
    if follow_up != PlanPatch::default() {
        plan = client.plan_update(plan.id, follow_up).await?;
    }
    Ok((plan, true))
}

async fn create_plan(shared: Arc<Shared>, args: PlanInput) -> ToolResult {
    let client = shared.client().await?;
    let workspace = args.workspace_path.clone();
    let usual = author_for(&client, &[&args]).await?;
    let prepared = prepare(args, usual)?;
    let failures = prepared.tag_failures.clone();
    let (plan, _) = create_one(&shared, &client, workspace.as_deref(), prepared).await?;
    // What the plan carries, which on an idempotent replay is what the first create attached.
    let attached = client.plan_tags(plan.id).await?;
    let tags: Vec<&str> = attached.iter().map(|tag| tag.tag.as_str()).collect();
    let mut lines = vec![format!("Created plan: {}", plan.id)];
    if !tags.is_empty() {
        lines.push(format!("Tagged: {}", tags.join(", ")));
    }
    lines.extend(
        failures
            .iter()
            .map(|(tag, reason)| format!("Could not tag \"{tag}\": {reason}")),
    );
    let plan_value = plan_json(&client, &plan).await?;
    lines.push(pretty(&plan_value));
    Ok(Outcome::new(
        lines.join("\n"),
        json!({ "plan": plan_value, "tagFailures": tag_failure_json(&failures), "tags": tags }),
    ))
}

async fn create_plans(shared: Arc<Shared>, args: CreatePlans) -> ToolResult {
    if args.plans.is_empty() {
        return Err(ToolError::new("create_plans: pass at least one plan"));
    }
    let workspaces: Vec<Option<String>> = args
        .plans
        .iter()
        .map(|plan| plan.workspace_path.clone())
        .collect();
    let client = shared.client().await?;
    let usual = author_for(&client, &args.plans.iter().collect::<Vec<_>>()).await?;
    let prepared = args
        .plans
        .into_iter()
        .map(|plan| prepare(plan, usual.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let failures: Vec<Value> = prepared
        .iter()
        .enumerate()
        .flat_map(|(index, plan)| {
            plan.tag_failures
                .iter()
                .map(move |(tag, reason)| json!({ "plan": index, "tag": tag, "reason": reason }))
        })
        .collect();
    // An idempotent replay of a plan that already exists is returned as it is; only the rest go
    // to the daemon, which creates them in one transaction.
    let mut slots: Vec<Result<Plan, usize>> = Vec::new();
    let mut drafts: Vec<PlanDraft> = Vec::new();
    for (mut plan, workspace) in prepared.into_iter().zip(workspaces) {
        if let Some(existing) = plan.existing
            && let Some(found) = client.plan_get(existing).await?
        {
            slots.push(Ok(found));
            continue;
        }
        plan.new.repository_id = resolve_repository(&shared, &client, &plan, workspace).await;
        slots.push(Err(drafts.len()));
        drafts.push(PlanDraft {
            plan: plan.new,
            status: plan.status,
            summary: plan.summary,
        });
    }
    let mut made = if drafts.is_empty() {
        Vec::new()
    } else {
        client
            .plan_create_many(drafts)
            .await
            .map_err(|err| ToolError::new(format!("create_plans: nothing was created ({err})")))?
    }
    .into_iter()
    .map(Some)
    .collect::<Vec<_>>();
    let created: Vec<Plan> = slots
        .into_iter()
        .map(|slot| match slot {
            Ok(plan) => Ok(plan),
            Err(at) => made
                .get_mut(at)
                .and_then(Option::take)
                .ok_or_else(|| ToolError::new("create_plans: the daemon returned too few plans")),
        })
        .collect::<Result<_, _>>()?;
    let total = created.len();
    let mut plans = Vec::with_capacity(total);
    for plan in &created {
        plans.push(plan_json(&client, plan).await?);
    }
    let mut text = format!("Created {total} plan(s):\n{}", pretty(&plans));
    for failure in &failures {
        text.push_str(&format!("\nCould not tag: {failure}"));
    }
    Ok(Outcome::new(
        text,
        json!({ "plans": plans, "totalCount": total, "tagFailures": failures }),
    ))
}

async fn get_plan(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let client = shared.client().await?;
    let plan_id = plan_id(&client, "id", &args.id).await?;
    let plan = client
        .plan_get(plan_id)
        .await?
        .ok_or_else(|| ToolError::new(format!("plan not found: {plan_id}")))?;
    let value = plan_json(&client, &plan).await?;
    Ok(Outcome::new(
        format!("Plan: {}\n{}", plan.id, pretty(&value)),
        json!({ "plan": value }),
    ))
}

async fn delete_plan(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let plan_id: PlanId = id("id", &args.id)?;
    let deleted = match shared.client().await?.plan_delete(plan_id).await {
        Ok(()) => true,
        Err(err) if is_not_found(&err) => false,
        Err(err) => return Err(err.into()),
    };
    let text = if deleted {
        format!("Deleted plan: {plan_id}")
    } else {
        format!("Plan not found or already deleted: {plan_id}")
    };
    Ok(Outcome::new(text, json!({ "deleted": deleted })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LinkPlanIssue {
    plan_id: String,
    /// The issue's key (`42`, `#42`, `ENG-42`) or its URL on the tracker.
    issue: String,
}

async fn link_plan_issue(shared: Arc<Shared>, args: LinkPlanIssue) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let links = shared
        .client()
        .await?
        .plan_link_issue(plan_id, args.issue)
        .await?;
    Ok(Outcome::new(
        format!("Linked issues of plan {plan_id}:\n{}", pretty(&links)),
        wrap("issues", &links)?,
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListPlans {
    #[serde(default)]
    statuses: Option<StringList>,
    #[serde(default)]
    statuses_enum: Option<StringList>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    assignees: Option<Vec<Option<String>>>,
    #[serde(default)]
    title_substring: Option<String>,
    #[serde(default)]
    sort_by: Option<String>,
    #[serde(default)]
    sort_order: Option<String>,
    #[serde(default, rename = "project")]
    _project: Option<Ignored>,
    #[serde(default)]
    project_id: Option<String>,
}

const LIST_DEFAULT: usize = 50;
const LIST_MAX: usize = 500;

/// What `list_plans_by_status` sorts by.
#[derive(Clone, Copy)]
enum SortKey {
    Created,
    Updated,
    Title,
    Status,
}

async fn list_plans(shared: Arc<Shared>, args: ListPlans) -> ToolResult {
    let wanted: Vec<String> = [args.statuses, args.statuses_enum]
        .into_iter()
        .flatten()
        .flat_map(|list| list.0)
        .collect();
    let filter = if wanted.is_empty() || wanted.iter().any(|s| s.trim().eq_ignore_ascii_case("all"))
    {
        None
    } else {
        Some(
            wanted
                .iter()
                .map(|s| status(s))
                .collect::<Result<Vec<_>, _>>()?,
        )
    };
    let assignees: Option<Vec<String>> = args
        .assignees
        .map(|list| list.into_iter().flatten().collect());
    let needle = non_blank(args.title_substring);
    let project: Option<ProjectId> = opt_id("projectId", non_blank(args.project_id).as_deref())?;

    let descending = !args
        .sort_order
        .as_deref()
        .is_some_and(|order| order.eq_ignore_ascii_case("asc"));
    let sort_by = args.sort_by.as_deref().map(str::to_ascii_lowercase);
    let key = match sort_by.as_deref() {
        None | Some("createdat" | "created_at") => SortKey::Created,
        Some("updatedat" | "updated_at") => SortKey::Updated,
        Some("title") => SortKey::Title,
        Some("status") => SortKey::Status,
        Some(other) => {
            return Err(ToolError::new(format!(
                "unknown sortBy {other:?}; use createdAt, updatedAt, title or status"
            )));
        }
    };
    let offset = usize::try_from(args.offset.unwrap_or(0).max(0)).unwrap_or(0);
    let limit = args
        .limit
        .map_or(LIST_DEFAULT, |n| {
            usize::try_from(n.max(1)).unwrap_or(LIST_DEFAULT)
        })
        .min(LIST_MAX);
    // The orders `plan.page` sorts in itself; any other is sorted here after the whole walk.
    let daemon_sort = match (key, descending) {
        (SortKey::Created, true) => Some(PlanSort::Created),
        (SortKey::Updated, true) => Some(PlanSort::Updated),
        (SortKey::Title, false) => Some(PlanSort::Title),
        _ => None,
    };
    let fast = daemon_sort.filter(|_| assignees.is_none());

    let client = shared.client().await?;
    let wanted_rows = offset.saturating_add(limit);
    let mut plans: Vec<Plan> = Vec::new();
    let mut after = None;
    let counts = loop {
        let page = client
            .plan_page(
                after,
                Some(PLAN_PAGE_MAX),
                filter.clone(),
                project,
                needle.clone(),
                Some(daemon_sort.unwrap_or_default()),
                None,
                None,
            )
            .await?;
        plans.extend(page.page.items.into_iter().map(|item| item.plan));
        match page.page.next {
            Some(next) if fast.is_none() || plans.len() < wanted_rows => after = Some(next),
            _ => break page.counts,
        }
    };

    let total = if fast.is_some() {
        let total: u32 = counts
            .iter()
            .filter(|(status, _)| filter.as_ref().is_none_or(|set| set.contains(status)))
            .map(|(_, count)| count)
            .sum();
        usize::try_from(total).unwrap_or(usize::MAX)
    } else {
        if let Some(set) = &assignees {
            plans.retain(|plan| {
                plan.assignee
                    .as_ref()
                    .is_some_and(|assignee| set.contains(assignee))
            });
        }
        if daemon_sort.is_none() {
            match key {
                SortKey::Created => plans.sort_by_key(|plan| plan.created_at),
                SortKey::Updated => plans.sort_by_key(|plan| plan.updated_at),
                SortKey::Title => plans.sort_by_key(|plan| plan.title.to_lowercase()),
                SortKey::Status => plans.sort_by_key(|plan| plan.status.as_str()),
            }
            if descending {
                plans.reverse();
            }
        }
        plans.len()
    };
    let page: Vec<Plan> = plans.into_iter().skip(offset).take(limit).collect();
    let text = if page.is_empty() {
        format!("No plans found (totalCount: {total}).")
    } else {
        format!("Plans ({} of {total}):\n{}", page.len(), pretty(&page))
    };
    Ok(Outcome::new(
        text,
        json!({ "plans": to_json(&page)?, "totalCount": total }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePlan {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Field<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    assignee: Field<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    summary: Field<String>,
    #[serde(default)]
    job_run_hooks_json: Field<String>,
    #[serde(default)]
    run_config_json: Field<String>,
    #[serde(default, rename = "project")]
    _project: Option<Ignored>,
    #[serde(default)]
    project_id: Field<String>,
}

fn json_field(name: &str, field: Field<String>) -> Result<Patch<Value>, ToolError> {
    Ok(match field {
        Field::Absent => Patch::Keep,
        Field::Null => Patch::Clear,
        Field::Value(text) => Patch::Set(json_text(name, &text)?),
    })
}

async fn update_plan(shared: Arc<Shared>, args: UpdatePlan) -> ToolResult {
    let plan_id: PlanId = id("id", &args.id)?;
    let patch = PlanPatch {
        title: non_blank(args.title),
        author: non_blank(args.author),
        category: non_blank(args.category),
        description: args.description.into_patch(),
        status: non_blank(args.status).map(|s| status(&s)).transpose()?,
        summary: args.summary.into_patch(),
        assignee: args.assignee.into_patch(),
        run_config: json_field("runConfigJson", args.run_config_json)?,
        job_run_hooks: json_field("jobRunHooksJson", args.job_run_hooks_json)?,
        repository_id: Patch::Keep,
        project_id: match args.project_id {
            Field::Absent => Patch::Keep,
            Field::Null => Patch::Clear,
            Field::Value(text) => Patch::Set(id("projectId", &text)?),
        },
    };
    let plan = shared.client().await?.plan_update(plan_id, patch).await?;
    Ok(Outcome::new(
        format!("Updated plan: {}\n{}", plan.id, pretty(&plan)),
        wrap("plan", &plan)?,
    ))
}
