//! Issue tools: create_issue, get_issue, update_issue, set_issue_labels, set_issue_assignees,
//! list_issue_labels, list_issue_assignees, list_issue_transitions, transition_issue,
//! close_issue, reopen_issue and comment_on_issue. They reach the repository's own tracker (its forge's
//! issues, or the Linear team or Jira project bound to it in the apps' Issues settings).

use std::sync::Arc;

use ot_client::domain::{
    IssueStateCategory, IssueStateReason, IssueSummary, IssueTransition, NewIssue, RepositoryId,
};
use ot_client::{Client, OtApiClient};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;

use crate::state::Shared;
use crate::support::{
    Outcome, ToolDef, ToolError, ToolResult, id, is_not_found, pretty, tool, wrap,
};

/// The variable a chat turn's agent gets with its chat's id (`ot_chat::CHAT_ID_ENV`).
const CHAT_ID_ENV: &str = "OT_CHAT_ID";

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
        tool::<Get, _, _>(
            "list_issue_transitions",
            format!(
                "The moves an issue can make from its current state: close or reopen on a \
                 forge, the workflow's states or transitions on Azure DevOps, Linear and Jira. \
                 Each has id (what transition_issue takes), name, and the state it lands in \
                 (name and category: open, started, done or cancelled). key as in get_issue. \
                 {repository}"
            ),
            list_issue_transitions,
        ),
        tool::<Transition, _, _>(
            "transition_issue",
            format!(
                "Make one of list_issue_transitions' moves (transition is its id). Closing may \
                 carry a reason (completed, not_planned or duplicate) where the tracker keeps \
                 one, and duplicateOf (the original's key) with the duplicate reason. key as in \
                 get_issue. Returns the issue afterwards. {repository}"
            ),
            transition_issue,
        ),
        tool::<Close, _, _>(
            "close_issue",
            format!(
                "Close an issue: makes the one move that lands in a done state, or a cancelled \
                 one for reason not_planned where the tracker has it. reason is completed, \
                 not_planned or duplicate (with duplicateOf, the original's key). An optional \
                 comment (Markdown) is posted first. With no such move, or several (a Jira \
                 workflow, say), it fails and lists them: pick one with transition_issue. key \
                 as in get_issue. Returns the issue afterwards. {repository}"
            ),
            close_issue,
        ),
        tool::<Reopen, _, _>(
            "reopen_issue",
            format!(
                "Reopen an issue: makes the one move back to an open state. An optional comment \
                 (Markdown) is posted first. With no such move, or several, it fails and lists \
                 them: pick one with transition_issue. key as in get_issue. Returns the issue \
                 afterwards. {repository}"
            ),
            reopen_issue,
        ),
        tool::<Comment, _, _>(
            "comment_on_issue",
            format!(
                "Add a comment (Markdown) to an issue, as the signed-in account; body must not \
                 be empty. key as in get_issue. Returns the comment, with its id and URL. \
                 {repository}"
            ),
            comment_on_issue,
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

/// Why an issue is closed, as a tool takes it: snake_case, as GitHub spells it.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Completed,
    #[serde(alias = "notPlanned")]
    NotPlanned,
    Duplicate,
}

impl From<Reason> for IssueStateReason {
    fn from(reason: Reason) -> Self {
        match reason {
            Reason::Completed => Self::Completed,
            Reason::NotPlanned => Self::NotPlanned,
            Reason::Duplicate => Self::Duplicate,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Transition {
    key: String,
    /// The move's id, from list_issue_transitions.
    transition: String,
    #[serde(default)]
    reason: Option<Reason>,
    /// The original issue's key, when closing as a duplicate.
    #[serde(default)]
    duplicate_of: Option<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Close {
    key: String,
    #[serde(default)]
    reason: Option<Reason>,
    /// The original issue's key, when closing as a duplicate.
    #[serde(default)]
    duplicate_of: Option<String>,
    /// Posted before the issue is closed.
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Reopen {
    key: String,
    /// Posted before the issue is reopened.
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Comment {
    key: String,
    body: String,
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
            // So an automation does not start on what its own run filed.
            std::env::var(CHAT_ID_ENV)
                .ok()
                .and_then(|id| id.trim().parse().ok()),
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

async fn list_issue_transitions(shared: Arc<Shared>, args: Get) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let transitions = client
        .issues_transitions(repository_id, args.key.clone())
        .await
        .map_err(|err| missing(&args.key, err))?;
    Ok(Outcome::new(
        pretty(&transitions),
        wrap("transitions", &transitions)?,
    ))
}

/// An issue summary after a move: where it landed, then the summary itself.
fn moved(issue: &IssueSummary) -> ToolResult {
    Ok(Outcome::new(
        format!(
            "{} is now {} ({})\n{}",
            issue.display_key(),
            issue.state.name,
            issue.url,
            pretty(issue)
        ),
        wrap("issue", issue)?,
    ))
}

async fn transition_issue(shared: Arc<Shared>, args: Transition) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let duplicate_of = args
        .duplicate_of
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    let issue = client
        .issues_transition(
            repository_id,
            args.key.clone(),
            args.transition,
            args.reason.map(Into::into),
            duplicate_of,
        )
        .await
        .map_err(|err| missing(&args.key, err))?;
    moved(&issue)
}

/// The one move among `transitions` that lands in `wanted` (the first category with any match
/// wins), for `what` ("close", "reopen"). None, or several, is an error that lists every move on
/// offer and points at transition_issue: it never guesses.
fn pick(
    key: &str,
    what: &str,
    transitions: &[IssueTransition],
    wanted: &[IssueStateCategory],
) -> Result<IssueTransition, ToolError> {
    let matches = wanted
        .iter()
        .map(|category| {
            transitions
                .iter()
                .filter(|move_| move_.to.category == *category)
                .collect::<Vec<_>>()
        })
        .find(|matches| !matches.is_empty())
        .unwrap_or_default();
    if let [only] = matches.as_slice() {
        return Ok((*only).clone());
    }
    let offered = if transitions.is_empty() {
        "none".to_owned()
    } else {
        transitions
            .iter()
            .map(|move_| {
                format!(
                    "{} ({}, to {} [{}])",
                    move_.id,
                    move_.name,
                    move_.to.name,
                    category_name(move_.to.category)
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let problem = if matches.is_empty() {
        format!("no move would {what} issue {key}")
    } else {
        format!("{} moves could {what} issue {key}", matches.len())
    };
    Err(ToolError::new(format!(
        "{problem}. On offer: {offered}. Pick one with transition_issue."
    )))
}

const fn category_name(category: IssueStateCategory) -> &'static str {
    match category {
        IssueStateCategory::Open => "open",
        IssueStateCategory::Started => "started",
        IssueStateCategory::Done => "done",
        IssueStateCategory::Cancelled => "cancelled",
    }
}

/// A close or reopen, as close_issue and reopen_issue ask for it.
struct Move<'a> {
    /// "close" or "reopen", for the error.
    what: &'a str,
    /// The categories to land in, the first with any move winning.
    wanted: &'a [IssueStateCategory],
    reason: Option<Reason>,
    duplicate_of: Option<String>,
}

/// Looks up the move, posts `comment` if there is one, then makes the move. The move is chosen
/// before commenting, so a refused close or reopen leaves no stray comment behind.
async fn move_with_comment(
    client: &Client,
    repository_id: RepositoryId,
    key: &str,
    comment: Option<String>,
    Move {
        what,
        wanted,
        reason,
        duplicate_of,
    }: Move<'_>,
) -> ToolResult {
    let transitions = client
        .issues_transitions(repository_id, key.to_owned())
        .await
        .map_err(|err| missing(key, err))?;
    let chosen = pick(key, what, &transitions, wanted)?;
    if let Some(body) = comment.filter(|body| !body.trim().is_empty()) {
        client
            .issues_comment(repository_id, key.to_owned(), body)
            .await
            .map_err(|err| missing(key, err))?;
    }
    let issue = client
        .issues_transition(
            repository_id,
            key.to_owned(),
            chosen.id,
            reason.map(Into::into),
            duplicate_of,
        )
        .await
        .map_err(|err| missing(key, err))?;
    moved(&issue)
}

async fn close_issue(shared: Arc<Shared>, args: Close) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let duplicate_of = args
        .duplicate_of
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    let wanted: &[IssueStateCategory] = if matches!(args.reason, Some(Reason::NotPlanned)) {
        &[IssueStateCategory::Cancelled, IssueStateCategory::Done]
    } else {
        &[IssueStateCategory::Done]
    };
    move_with_comment(
        &client,
        repository_id,
        &args.key,
        args.comment,
        Move {
            what: "close",
            wanted,
            reason: args.reason,
            duplicate_of,
        },
    )
    .await
}

async fn reopen_issue(shared: Arc<Shared>, args: Reopen) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    move_with_comment(
        &client,
        repository_id,
        &args.key,
        args.comment,
        Move {
            what: "reopen",
            wanted: &[IssueStateCategory::Open],
            reason: None,
            duplicate_of: None,
        },
    )
    .await
}

async fn comment_on_issue(shared: Arc<Shared>, args: Comment) -> ToolResult {
    let client = shared.client().await?;
    let repository_id = repository(
        &shared,
        &client,
        args.repository_id.as_deref(),
        args.workspace_path.as_deref(),
    )
    .await?;
    let comment = client
        .issues_comment(repository_id, args.key.clone(), args.body)
        .await
        .map_err(|err| missing(&args.key, err))?;
    let url = comment.url.as_deref().unwrap_or("");
    Ok(Outcome::new(
        format!("Commented on {} {url}\n{}", args.key, pretty(&comment)),
        wrap("comment", &comment)?,
    ))
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{IssueState, IssueStateCategory, IssueTransition};

    use super::pick;

    fn to(id: &str, category: IssueStateCategory) -> IssueTransition {
        IssueTransition {
            id: id.to_owned(),
            name: id.to_owned(),
            to: IssueState {
                name: id.to_owned(),
                category,
                reason: None,
            },
        }
    }

    #[test]
    fn a_close_takes_the_one_done_move() {
        let moves = [
            to("start", IssueStateCategory::Started),
            to("done", IssueStateCategory::Done),
            to("cancel", IssueStateCategory::Cancelled),
        ];
        let chosen = pick("ENG-1", "close", &moves, &[IssueStateCategory::Done]);
        assert_eq!(chosen.map(|m| m.id).ok().as_deref(), Some("done"));
        let not_planned = pick(
            "ENG-1",
            "close",
            &moves,
            &[IssueStateCategory::Cancelled, IssueStateCategory::Done],
        );
        assert_eq!(not_planned.map(|m| m.id).ok().as_deref(), Some("cancel"));
        // A forge has no cancelled state: not planned falls back to its one close.
        let forge = [IssueTransition::close()];
        let fallback = pick(
            "1",
            "close",
            &forge,
            &[IssueStateCategory::Cancelled, IssueStateCategory::Done],
        );
        assert_eq!(fallback.map(|m| m.id).ok().as_deref(), Some("close"));
    }

    #[test]
    fn several_matches_or_none_fail_and_list_the_moves() {
        let moves = [
            to("resolve", IssueStateCategory::Done),
            to("ship", IssueStateCategory::Done),
            to("start", IssueStateCategory::Started),
        ];
        let ambiguous = pick("ENG-1", "close", &moves, &[IssueStateCategory::Done])
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(ambiguous.contains("2 moves could close"), "{ambiguous}");
        for id in ["resolve", "ship", "start", "transition_issue"] {
            assert!(ambiguous.contains(id), "{ambiguous}");
        }
        let none = pick("ENG-1", "reopen", &moves, &[IssueStateCategory::Open])
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(none.contains("no move would reopen"), "{none}");
        assert!(none.contains("transition_issue"), "{none}");
    }
}
