//! Issue tools: create_issue, get_issue, update_issue, set_issue_labels, set_issue_assignees,
//! list_issue_labels, list_issue_assignees. They reach the repository's own tracker (its forge's
//! issues, or the Linear team or Jira project bound to it in the apps' Issues settings).

use std::sync::Arc;

use ot_client::domain::{NewIssue, RepositoryId};
use ot_client::{Client, OtApiClient};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;

use crate::state::Shared;
use crate::support::{
    Outcome, ToolDef, ToolError, ToolResult, id, is_not_found, pretty, tool, wrap,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    let repository = "The repository is repositoryId when given; otherwise the one behind \
        workspacePath, which on stdio defaults to the folder you are working in.";
    vec![
        tool::<Create, _, _>(
            "create_issue",
            format!(
                "File an issue in the repository's issue tracker (GitHub, GitLab, Azure DevOps, \
                 Forgejo, or the Linear team / Jira project bound to it). Requires title; \
                 optional body (Markdown), labels and assignees (\"@me\" is the signed-in \
                 account). Returns the issue's key and URL. {repository}"
            ),
            create_issue,
        ),
        tool::<Get, _, _>(
            "get_issue",
            format!(
                "Read one issue from the repository's tracker, with its body and comments. \
                 key is the tracker's own: 42 or #42 on a forge, ENG-42 on Linear or Jira. \
                 {repository}"
            ),
            get_issue,
        ),
        tool::<Update, _, _>(
            "update_issue",
            format!(
                "Change an issue's title and/or body (Markdown); give at least one. key as in \
                 get_issue. Returns the issue afterwards. {repository}"
            ),
            update_issue,
        ),
        tool::<SetLabels, _, _>(
            "set_issue_labels",
            format!(
                "Replace ALL of an issue's labels with labels (names, as list_issue_labels \
                 gives them); an empty list clears them. A tracker may refuse. {repository}"
            ),
            set_issue_labels,
        ),
        tool::<SetAssignees, _, _>(
            "set_issue_assignees",
            format!(
                "Replace ALL of an issue's assignees with assignees (the id from \
                 list_issue_assignees, or \"@me\"); an empty list clears them. Linear and Jira \
                 take one assignee; some trackers do not support assigning. {repository}"
            ),
            set_issue_assignees,
        ),
        tool::<Repo, _, _>(
            "list_issue_labels",
            format!(
                "The labels the repository's tracker offers, with colour and description where \
                 it has them. {repository}"
            ),
            list_issue_labels,
        ),
        tool::<Repo, _, _>(
            "list_issue_assignees",
            format!(
                "The people an issue in the repository can be assigned to: id (what \
                 set_issue_assignees takes), login and name. {repository}"
            ),
            list_issue_assignees,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Create {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    assignees: Vec<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Get {
    key: String,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Update {
    key: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetLabels {
    key: String,
    labels: Vec<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetAssignees {
    key: String,
    assignees: Vec<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Repo {
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

/// `repository_id` when given, else the registered checkout behind `workspace_path` (default:
/// the folder the agent works in).
async fn repository(
    shared: &Shared,
    client: &Client,
    repository_id: Option<&str>,
    workspace_path: Option<&str>,
) -> Result<RepositoryId, ToolError> {
    if let Some(explicit) = repository_id.filter(|value| !value.trim().is_empty()) {
        return id("repositoryId", explicit);
    }
    let path = match workspace_path.filter(|path| !path.trim().is_empty()) {
        Some(path) => path.to_owned(),
        None => shared
            .cwd()
            .map(|cwd| cwd.to_string_lossy().into_owned())
            .ok_or_else(|| {
                ToolError::new("name the repository: pass repositoryId or workspacePath")
            })?,
    };
    client
        .checkout_resolve(path.clone())
        .await?
        .map(|resolved| resolved.repository.id)
        .ok_or_else(|| {
            ToolError::new(format!(
                "{path} is not inside a registered checkout; pass repositoryId"
            ))
        })
}

async fn create_issue(shared: Arc<Shared>, args: Create) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let issue = client
        .issues_create(
            repository_id,
            NewIssue {
                title: args.title,
                body: args.body.unwrap_or_default(),
                labels: args.labels,
                assignees: args.assignees,
            },
        )
        .await?;
    Ok(Outcome::new(
        format!(
            "Filed {}: {}\n{}",
            issue.display_key(),
            issue.url,
            pretty(&issue)
        ),
        wrap("issue", &issue)?,
    ))
}

async fn get_issue(shared: Arc<Shared>, args: Get) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    match client.issues_get(repository_id, args.key.clone()).await {
        Ok(issue) => Ok(Outcome::new(issue.as_context(), wrap("issue", &issue)?)),
        Err(err) if is_not_found(&err) => {
            Err(ToolError::new(format!("issue {} not found", args.key)))
        }
        Err(err) => Err(err.into()),
    }
}

/// An issue as written back after a change: its context text, and the issue itself.
fn changed(issue: &ot_client::domain::Issue) -> ToolResult {
    Ok(Outcome::new(issue.as_context(), wrap("issue", issue)?))
}

fn missing(key: &str, err: ot_client::ClientError) -> ToolError {
    if is_not_found(&err) {
        ToolError::new(format!("issue {key} not found"))
    } else {
        err.into()
    }
}

async fn update_issue(shared: Arc<Shared>, args: Update) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let issue = client
        .issues_update(repository_id, args.key.clone(), args.title, args.body)
        .await
        .map_err(|err| missing(&args.key, err))?;
    changed(&issue)
}

async fn set_issue_labels(shared: Arc<Shared>, args: SetLabels) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let issue = client
        .issues_set_labels(repository_id, args.key.clone(), args.labels)
        .await
        .map_err(|err| missing(&args.key, err))?;
    changed(&issue)
}

async fn set_issue_assignees(shared: Arc<Shared>, args: SetAssignees) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let issue = client
        .issues_set_assignees(repository_id, args.key.clone(), args.assignees)
        .await
        .map_err(|err| missing(&args.key, err))?;
    changed(&issue)
}

async fn list_issue_labels(shared: Arc<Shared>, args: Repo) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let labels = client.issues_labels(repository_id, None).await?;
    Ok(Outcome::new(pretty(&labels), wrap("labels", &labels)?))
}

async fn list_issue_assignees(shared: Arc<Shared>, args: Repo) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let users = client.issues_assignable_users(repository_id, None).await?;
    Ok(Outcome::new(pretty(&users), wrap("assignees", &users)?))
}
