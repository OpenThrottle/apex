//! Azure Boards work items through the `az` CLI (the `azure-devops` extension).
//!
//! Every call is a typed argv with `--org` and `--output json`. Text a person wrote (a comment or
//! a description) never rides in argv: it is written to a private temp file and handed over with
//! `az devops invoke --in-file`, which the file's guard deletes afterwards.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use ot_loop::AzureRepo;
use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueLabel, IssueState, IssueStateCategory, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, IssueUser, NewIssue,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::cli::{Call, issue_number, parse_json, run};
use crate::{BoxFuture, IssueError, IssueTracker, checked_new_issue, comment_body};

/// The states a work item counts as closed in, when a listing wants open or closed issues. WIQL
/// cannot filter on a state's category, so this names the states the built-in Basic, Agile, Scrum
/// and CMMI processes use; a custom process's closed states are removed again after the listing
/// by their real category.
const CLOSED_STATES: &str = "'Closed','Done','Removed','Resolved'";

/// The comments API is still a preview on Azure DevOps Services.
const COMMENTS_API: &str = "7.1-preview";

/// Work items in one Azure DevOps project, through `az boards`.
#[derive(Debug)]
pub struct AzureTracker {
    /// The `az` program.
    pub az: OsString,
    /// The `PATH` `az` runs with; `None` keeps the daemon's.
    pub path: Option<OsString>,
    /// The checkout the calls run in.
    pub dir: PathBuf,
    /// The organization URL passed as `--org` (`https://dev.azure.com/acme`).
    pub org_url: String,
    /// The project work items live in.
    pub project: String,
    /// The type listed and created. `Issue` fits the Basic process; Agile, Scrum and CMMI projects
    /// use `User Story`, `Product Backlog Item`, `Requirement` or `Bug`, so callers may set it.
    pub work_item_type: String,
    /// States per work item type, asked of Azure once.
    states: Mutex<HashMap<String, Vec<IssueState>>>,
}

impl AzureTracker {
    /// The tracker for the repository `remote_url` points at; `None` when it is not an Azure
    /// DevOps remote.
    #[must_use]
    pub fn for_remote(dir: PathBuf, remote_url: &str) -> Option<Self> {
        let repo = AzureRepo::parse(remote_url)?;
        Some(Self {
            az: OsString::from("az"),
            path: None,
            dir,
            org_url: repo.org_url,
            project: repo.project,
            work_item_type: "Issue".to_owned(),
            states: Mutex::new(HashMap::new()),
        })
    }

    /// Run `az <args> --org <org> --output json`; `--project` is up to the caller.
    async fn az(&self, args: &[&str], cancel: &CancellationToken) -> Result<String, IssueError> {
        let mut full: Vec<&str> = args.to_vec();
        full.extend(["--org", &self.org_url, "--output", "json"]);
        let call = Call {
            program: &self.az,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &full,
            env: &[],
            stdin: None,
        };
        run(&call, cancel).await
    }

    fn issue_url(&self, project: &str, id: u64) -> String {
        format!(
            "{}/{}/_workitems/edit/{id}",
            self.org_url.trim_end_matches('/'),
            percent_encode(project)
        )
    }

    /// The states of work item type `work_item_type`, with their categories.
    async fn states_for(
        &self,
        work_item_type: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueState>, IssueError> {
        if let Some(known) = self
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(work_item_type)
        {
            return Ok(known.clone());
        }
        let project = format!("project={}", self.project);
        let kind = format!("type={work_item_type}");
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "workItemTypeStates",
                    "--route-parameters",
                    &project,
                    &kind,
                    "--api-version",
                    "7.1-preview",
                ],
                cancel,
            )
            .await?;
        let states = parse_states(&parse_json("az", &out)?);
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(work_item_type.to_owned(), states.clone());
        Ok(states)
    }

    /// Like [`Self::states_for`], but a listing is still worth showing when Azure will not name the
    /// states: only cancellation fails it.
    async fn states_or_empty(
        &self,
        work_item_type: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueState>, IssueError> {
        match self.states_for(work_item_type, cancel).await {
            Ok(states) => Ok(states),
            Err(IssueError::Cancelled) => Err(IssueError::Cancelled),
            Err(_) => Ok(Vec::new()),
        }
    }

    async fn show(&self, id: u64, cancel: &CancellationToken) -> Result<Value, IssueError> {
        let id = id.to_string();
        let out = self
            .az(&["boards", "work-item", "show", "--id", &id], cancel)
            .await?;
        parse_json("az", &out)
    }

    fn summary_of(&self, item: &Value, states: &[IssueState]) -> Result<IssueSummary, IssueError> {
        summary_from_item(item, states, &self.org_url, &self.project)
    }

    async fn list_items(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueSummary>, IssueError> {
        let wiql = build_wiql(&self.work_item_type, filter);
        let out = self
            .az(
                &[
                    "boards",
                    "query",
                    "--wiql",
                    &wiql,
                    "--project",
                    &self.project,
                ],
                cancel,
            )
            .await?;
        let items: Vec<Value> = parse_json("az", &out)?;
        let states = self.states_or_empty(&self.work_item_type, cancel).await?;
        let mut issues = Vec::new();
        for item in &items {
            let summary = self.summary_of(item, &states)?;
            if filter.state.admits(summary.state.category) {
                issues.push(summary);
            }
        }
        issues.truncate(filter.capped_limit());
        Ok(issues)
    }

    async fn get_issue(&self, key: &str, cancel: &CancellationToken) -> Result<Issue, IssueError> {
        let id = issue_number(key)?;
        let item = self.show(id, cancel).await?;
        let states = self
            .states_or_empty(&item_type(&item, &self.work_item_type), cancel)
            .await?;
        let summary = self.summary_of(&item, &states)?;
        let fields = item.get("fields");
        let text = |name: &str| {
            fields
                .and_then(|f| f.get(name))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let project = self.project.clone();
        let id_text = id.to_string();
        let route = format!("project={project}");
        let route_id = format!("workItemId={id_text}");
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "comments",
                    "--route-parameters",
                    &route,
                    &route_id,
                    "--api-version",
                    COMMENTS_API,
                ],
                cancel,
            )
            .await?;
        Ok(Issue {
            body: text("System.Description").unwrap_or_default(),
            author: fields
                .and_then(|f| f.get("System.CreatedBy"))
                .and_then(identity),
            created_at: text("System.CreatedDate"),
            comments: parse_comments(&parse_json("az", &out)?),
            ..Issue::new(summary)
        })
    }

    async fn add_comment(
        &self,
        key: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        let body = comment_body(body)?;
        let id = issue_number(key)?;
        let payload = serde_json::json!({ "text": body }).to_string();
        let file = TempJson::write(&payload)?;
        let route = format!("project={}", self.project);
        let route_id = format!("workItemId={id}");
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "comments",
                    "--route-parameters",
                    &route,
                    &route_id,
                    "--http-method",
                    "POST",
                    "--api-version",
                    COMMENTS_API,
                    "--in-file",
                    &file.path_text(),
                ],
                cancel,
            )
            .await?;
        let recorded: Value = parse_json("az", &out)?;
        let mut comment = comment_from(&recorded).unwrap_or_default();
        if comment.body.is_empty() {
            body.clone_into(&mut comment.body);
        }
        Ok(comment)
    }

    /// The work item as a summary, its type's states, and the moves it can make.
    async fn load_transitions(
        &self,
        id: u64,
        cancel: &CancellationToken,
    ) -> Result<(IssueSummary, Vec<IssueState>, Vec<IssueTransition>), IssueError> {
        let item = self.show(id, cancel).await?;
        let states = self
            .states_for(&item_type(&item, &self.work_item_type), cancel)
            .await?;
        let summary = self.summary_of(&item, &states)?;
        let moves = transitions_from(&states, &summary.state.name);
        Ok((summary, states, moves))
    }

    async fn make_transition(
        &self,
        key: &str,
        transition: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let id = issue_number(key)?;
        let (_, states, moves) = self.load_transitions(id, cancel).await?;
        let chosen = moves
            .iter()
            .find(|candidate| candidate.id == transition)
            .ok_or_else(|| {
                IssueError::Invalid(format!(
                    "{transition:?} is not a state work item {id} can move to"
                ))
            })?;
        let id_text = id.to_string();
        let out = self
            .az(
                &[
                    "boards",
                    "work-item",
                    "update",
                    "--id",
                    &id_text,
                    "--state",
                    &chosen.id,
                ],
                cancel,
            )
            .await?;
        self.summary_of(&parse_json("az", &out)?, &states)
    }

    async fn create_issue(
        &self,
        issue: &NewIssue,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let issue = checked_new_issue(issue)?;
        let tags = format!("System.Tags={}", issue.labels.join("; "));
        let mut args = vec![
            "boards",
            "work-item",
            "create",
            "--type",
            self.work_item_type.as_str(),
            "--title",
            issue.title.as_str(),
            "--project",
            self.project.as_str(),
        ];
        if !issue.labels.is_empty() {
            args.extend(["--fields", tags.as_str()]);
        }
        if let Some(assignee) = issue.assignees.first() {
            args.extend(["--assigned-to", assignee.as_str()]);
        }
        let out = self.az(&args, cancel).await?;
        let created: Value = parse_json("az", &out)?;
        let id = item_id(&created)?;
        if !issue.body.is_empty() {
            // The body is set after creation, through a JSON patch read from a file.
            let patch = serde_json::json!([
                { "op": "add", "path": "/fields/System.Description", "value": issue.body }
            ])
            .to_string();
            let file = TempJson::write(&patch)?;
            let route = format!("project={}", self.project);
            let route_id = format!("id={id}");
            self.az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "workItems",
                    "--route-parameters",
                    &route,
                    &route_id,
                    "--http-method",
                    "PATCH",
                    "--media-type",
                    "application/json-patch+json",
                    "--api-version",
                    "7.1",
                    "--in-file",
                    &file.path_text(),
                ],
                cancel,
            )
            .await
            .map_err(|err| match err {
                IssueError::Cancelled => IssueError::Cancelled,
                other => IssueError::Failed(format!(
                    "created work item {id} but could not set its description: {other}"
                )),
            })?;
        }
        let states = self
            .states_or_empty(&item_type(&created, &self.work_item_type), cancel)
            .await?;
        self.summary_of(&created, &states)
    }
}

impl IssueTracker for AzureTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::AzureDevOps
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(self.list_items(filter, cancel))
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.get_issue(key, cancel))
    }

    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(self.add_comment(key, body, cancel))
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(async move {
            let id = issue_number(key)?;
            let (_, _, moves) = self.load_transitions(id, cancel).await?;
            Ok(moves)
        })
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(self.make_transition(key, transition, cancel))
    }

    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(self.create_issue(issue, cancel))
    }
}

/// A private temp file holding a JSON request body, deleted when dropped.
struct TempJson(PathBuf);

impl TempJson {
    fn write(json: &str) -> Result<Self, IssueError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "ot-azure-{}-{nanos}-{}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|err| IssueError::Failed(format!("could not write a temp file: {err}")))?;
        let guard = Self(path);
        file.write_all(json.as_bytes())
            .map_err(|err| IssueError::Failed(format!("could not write a temp file: {err}")))?;
        Ok(guard)
    }

    fn path_text(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempJson {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `text` with everything outside the unreserved set as `%XX`.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `text` as a WIQL string literal's contents: a quote is doubled.
fn wiql_escape(text: &str) -> String {
    text.replace('\'', "''")
}

/// The WIQL a listing asks `az boards query` for.
fn build_wiql(work_item_type: &str, filter: &IssueFilter) -> String {
    let mut clauses = vec![
        "[System.TeamProject] = @project".to_owned(),
        format!("[System.WorkItemType] = '{}'", wiql_escape(work_item_type)),
    ];
    match filter.state {
        IssueStateFilter::Open => {
            clauses.push(format!("[System.State] NOT IN ({CLOSED_STATES})"));
        }
        IssueStateFilter::Closed => clauses.push(format!("[System.State] IN ({CLOSED_STATES})")),
        IssueStateFilter::All => {}
    }
    if let Some(assignee) = filter.assignee() {
        if assignee == "@me" {
            clauses.push("[System.AssignedTo] = @Me".to_owned());
        } else {
            clauses.push(format!(
                "[System.AssignedTo] CONTAINS '{}'",
                wiql_escape(assignee)
            ));
        }
    }
    for label in &filter.labels {
        let label = label.trim();
        if !label.is_empty() {
            clauses.push(format!("[System.Tags] CONTAINS '{}'", wiql_escape(label)));
        }
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        clauses.push(format!("[System.Title] CONTAINS '{}'", wiql_escape(query)));
    }
    format!(
        "SELECT [System.Id] FROM WorkItems WHERE {} ORDER BY [System.ChangedDate] DESC",
        clauses.join(" AND ")
    )
}

/// What an Azure state category means here: Proposed is not started, InProgress is, Resolved and
/// Completed are done, Removed is dropped.
fn category_of(azure: &str) -> IssueStateCategory {
    match azure.to_ascii_lowercase().as_str() {
        "inprogress" => IssueStateCategory::Started,
        "resolved" | "completed" => IssueStateCategory::Done,
        "removed" => IssueStateCategory::Cancelled,
        _ => IssueStateCategory::Open,
    }
}

/// A guess at a state's category from its name, for when Azure did not list the type's states.
fn category_from_name(name: &str) -> IssueStateCategory {
    match name.to_ascii_lowercase().as_str() {
        "closed" | "done" | "resolved" | "completed" => IssueStateCategory::Done,
        "removed" | "cancelled" | "canceled" => IssueStateCategory::Cancelled,
        "active" | "doing" | "committed" | "in progress" | "in development" => {
            IssueStateCategory::Started
        }
        _ => IssueStateCategory::Open,
    }
}

/// The states in a `workItemTypeStates` answer.
fn parse_states(answer: &Value) -> Vec<IssueState> {
    answer
        .get("value")
        .and_then(Value::as_array)
        .map(|states| {
            states
                .iter()
                .filter_map(|state| {
                    let name = state.get("name")?.as_str()?;
                    let category = state.get("category").and_then(Value::as_str).unwrap_or("");
                    Some(IssueState {
                        name: name.to_owned(),
                        category: category_of(category),
                        reason: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every state but the current one, as a move.
fn transitions_from(states: &[IssueState], current: &str) -> Vec<IssueTransition> {
    states
        .iter()
        .filter(|state| !state.name.eq_ignore_ascii_case(current))
        .map(|state| IssueTransition {
            id: state.name.clone(),
            name: state.name.clone(),
            to: state.clone(),
        })
        .collect()
}

/// A person from an identity (`{displayName, uniqueName}`) or a plain string.
fn identity(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Object(_) => value
            .get("displayName")
            .and_then(Value::as_str)
            .or_else(|| value.get("uniqueName").and_then(Value::as_str))?,
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The comments in a `comments` answer, oldest first.
fn parse_comments(answer: &Value) -> Vec<IssueComment> {
    let mut comments: Vec<IssueComment> = answer
        .get("comments")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(comment_from).collect())
        .unwrap_or_default();
    comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    comments
}

fn comment_from(value: &Value) -> Option<IssueComment> {
    let body = value.get("text")?.as_str()?;
    Some(IssueComment {
        author: value.get("createdBy").and_then(identity),
        body: body.to_owned(),
        created_at: value
            .get("createdDate")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..IssueComment::default()
    })
}

fn item_id(item: &Value) -> Result<u64, IssueError> {
    item.get("id")
        .or_else(|| item.get("fields").and_then(|f| f.get("System.Id")))
        .and_then(Value::as_u64)
        .ok_or_else(|| IssueError::Failed("az printed a work item without an id".to_owned()))
}

fn item_type(item: &Value, default: &str) -> String {
    item.get("fields")
        .and_then(|f| f.get("System.WorkItemType"))
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_owned()
}

/// A work item as a listing entry. `states` names the work item type's states; a state it does not
/// know is read by its name.
fn summary_from_item(
    item: &Value,
    states: &[IssueState],
    org_url: &str,
    project: &str,
) -> Result<IssueSummary, IssueError> {
    let id = item_id(item)?;
    let fields = item.get("fields").unwrap_or(&Value::Null);
    let text = |name: &str| fields.get(name).and_then(Value::as_str);
    let state_name = text("System.State").unwrap_or("").to_owned();
    let category = states
        .iter()
        .find(|state| state.name.eq_ignore_ascii_case(&state_name))
        .map_or_else(|| category_from_name(&state_name), |state| state.category);
    let item_project = text("System.TeamProject").unwrap_or(project);
    Ok(IssueSummary {
        tracker: IssueTrackerKind::AzureDevOps,
        key: id.to_string(),
        title: text("System.Title").unwrap_or("").to_owned(),
        state: IssueState {
            name: state_name,
            category,
            reason: None,
        },
        assignees: fields
            .get("System.AssignedTo")
            .and_then(identity)
            .into_iter()
            .map(IssueUser::named)
            .collect(),
        labels: text("System.Tags")
            .map(|tags| {
                tags.split(';')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(IssueLabel::named)
                    .collect()
            })
            .unwrap_or_default(),
        url: format!(
            "{}/{}/_workitems/edit/{id}",
            org_url.trim_end_matches('/'),
            percent_encode(item_project)
        ),
        updated_at: text("System.ChangedDate").map(str::to_owned),
        priority: None,
        project: None,
        cycle: None,
        estimate: None,
        parent: None,
    })
}

impl AzureTracker {
    /// The folder the calls run in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The page of work item `id`.
    #[must_use]
    pub fn url_of(&self, id: u64) -> String {
        self.issue_url(&self.project, id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const STATES: &str = r#"{"count":4,"value":[
        {"name":"New","category":"Proposed","color":"b2b2b2"},
        {"name":"Active","category":"InProgress","color":"007acc"},
        {"name":"Resolved","category":"Resolved","color":"ff9d00"},
        {"name":"Closed","category":"Completed","color":"339933"},
        {"name":"Removed","category":"Removed","color":"ffffff"}]}"#;

    const ITEM: &str = r#"{"id":7,"rev":3,"fields":{
        "System.TeamProject":"My Proj","System.WorkItemType":"Issue",
        "System.Title":"Crash on launch","System.State":"Active",
        "System.AssignedTo":{"displayName":"Alice","uniqueName":"alice@example.com"},
        "System.Tags":"bug; ui","System.ChangedDate":"2026-01-02T03:04:05Z",
        "System.CreatedDate":"2026-01-01T00:00:00Z",
        "System.CreatedBy":{"displayName":"Bob"},
        "System.Description":"<div>It crashes.</div>"}}"#;

    fn has_pair(call: &[String], flag: &str, value: &str) -> bool {
        call.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    fn tracker(bin: &Bin, script: &str) -> Result<AzureTracker, Box<dyn std::error::Error>> {
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/My%20Proj/_git/app",
        )
        .ok_or("not an Azure remote")?;
        tracker.az = bin.stub("az", script)?.into_os_string();
        Ok(tracker)
    }

    fn answers(extra: &str) -> String {
        format!(
            r#"case "$*" in
*workItemTypeStates*) cat <<'EOF'
{STATES}
EOF
;;
{extra}
*) echo '{{}}' ;;
esac"#
        )
    }

    #[test]
    fn wiql_escapes_and_filters() {
        let filter = IssueFilter {
            state: IssueStateFilter::Open,
            assignee: Some("O'Brien".to_owned()),
            labels: vec!["bug".to_owned(), "it's".to_owned()],
            query: "can't".to_owned(),
            limit: 10,
            ..IssueFilter::default()
        };
        let wiql = build_wiql("Issue", &filter);
        assert!(wiql.starts_with(
            "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project"
        ));
        assert!(wiql.contains("[System.WorkItemType] = 'Issue'"));
        assert!(wiql.contains("[System.State] NOT IN ('Closed','Done','Removed','Resolved')"));
        assert!(wiql.contains("[System.AssignedTo] CONTAINS 'O''Brien'"));
        assert!(wiql.contains("[System.Tags] CONTAINS 'bug' AND [System.Tags] CONTAINS 'it''s'"));
        assert!(wiql.contains("[System.Title] CONTAINS 'can''t'"));
        assert!(wiql.ends_with("ORDER BY [System.ChangedDate] DESC"));

        let closed = build_wiql(
            "User Story",
            &IssueFilter {
                state: IssueStateFilter::Closed,
                assignee: Some("@me".to_owned()),
                ..IssueFilter::default()
            },
        );
        assert!(closed.contains("[System.State] IN ('Closed'"));
        assert!(closed.contains("[System.AssignedTo] = @Me"));
        let all = build_wiql(
            "Issue",
            &IssueFilter {
                state: IssueStateFilter::All,
                ..IssueFilter::default()
            },
        );
        assert!(!all.contains("[System.State]"));
    }

    #[test]
    fn categories_map_from_azure() -> TestResult {
        let states = parse_states(&serde_json::from_str(STATES)?);
        let by = |name: &str| states.iter().find(|s| s.name == name).map(|s| s.category);
        assert_eq!(by("New"), Some(IssueStateCategory::Open));
        assert_eq!(by("Active"), Some(IssueStateCategory::Started));
        assert_eq!(by("Resolved"), Some(IssueStateCategory::Done));
        assert_eq!(by("Closed"), Some(IssueStateCategory::Done));
        assert_eq!(by("Removed"), Some(IssueStateCategory::Cancelled));
        assert_eq!(category_of("Mystery"), IssueStateCategory::Open);
        let moves = transitions_from(&states, "active");
        assert_eq!(moves.len(), 4);
        assert!(moves.iter().all(|m| m.id != "Active" && m.id == m.name));
        Ok(())
    }

    #[test]
    fn items_and_comments_parse() -> TestResult {
        let item: Value = serde_json::from_str(ITEM)?;
        let states = parse_states(&serde_json::from_str(STATES)?);
        let summary = summary_from_item(&item, &states, "https://dev.azure.com/acme", "x")?;
        assert_eq!(summary.key, "7");
        assert_eq!(summary.title, "Crash on launch");
        assert_eq!(summary.state.category, IssueStateCategory::Started);
        assert_eq!(summary.assignees, vec![IssueUser::named("Alice")]);
        assert_eq!(
            summary.labels,
            vec![IssueLabel::named("bug"), IssueLabel::named("ui")]
        );
        assert_eq!(
            summary.url,
            "https://dev.azure.com/acme/My%20Proj/_workitems/edit/7"
        );
        assert_eq!(summary.updated_at.as_deref(), Some("2026-01-02T03:04:05Z"));

        let comments = parse_comments(&serde_json::from_str(
            r#"{"comments":[
                {"text":"second","createdBy":{"displayName":"Bob"},"createdDate":"2026-01-02T00:00:00Z"},
                {"text":"first","createdBy":{"uniqueName":"a@x"},"createdDate":"2026-01-01T00:00:00Z"}]}"#,
        )?);
        assert_eq!(comments[0].body, "first");
        assert_eq!(comments[0].author.as_deref(), Some("a@x"));
        assert_eq!(comments[1].author.as_deref(), Some("Bob"));
        assert!(summary_from_item(&Value::Null, &[], "o", "p").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn list_runs_a_query_and_caches_states() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            "*\"boards query\"*) cat <<'EOF'\n[{ITEM},{{\"id\":8,\"fields\":{{\"System.Title\":\"Old\",\"System.State\":\"Closed\"}}}}]\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let cancel = CancellationToken::new();
        let filter = IssueFilter::default();
        let issues = tracker.list(&filter, &cancel).await?;
        assert_eq!(issues.len(), 1, "the closed item is filtered out");
        assert_eq!(issues[0].key, "7");
        tracker.list(&filter, &cancel).await?;
        let calls = bin.calls("az");
        let state_calls = calls
            .iter()
            .filter(|c| c.iter().any(|a| a == "workItemTypeStates"))
            .count();
        assert_eq!(state_calls, 1);
        let query = calls
            .iter()
            .find(|c| c.starts_with(&["boards".to_owned(), "query".to_owned()]))
            .ok_or("no query")?;
        assert!(has_pair(query, "--project", "My Proj"));
        assert!(has_pair(query, "--org", "https://dev.azure.com/acme"));
        assert!(has_pair(query, "--output", "json"));
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_the_item_and_its_comments() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            "*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;\n*comments*) cat <<'EOF'\n{{\"comments\":[{{\"text\":\"Me too\",\"createdBy\":{{\"displayName\":\"Carol\"}},\"createdDate\":\"2026-01-03T00:00:00Z\"}}]}}\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let issue = tracker.get("#7", &CancellationToken::new()).await?;
        assert_eq!(issue.summary.key, "7");
        assert_eq!(issue.body, "<div>It crashes.</div>");
        assert_eq!(issue.author.as_deref(), Some("Bob"));
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].author.as_deref(), Some("Carol"));
        assert!(matches!(
            tracker.get("ENG-1", &CancellationToken::new()).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn comment_text_stays_out_of_argv() -> TestResult {
        let bin = Bin::new()?;
        let capture = bin.path().join("captured.json");
        let script = answers(&format!(
            "*comments*) for a in \"$@\"; do if [ \"$prev\" = \"--in-file\" ]; then cat \"$a\" > '{}'; fi; prev=\"$a\"; done\necho '{{\"text\":\"secret words\",\"createdBy\":{{\"displayName\":\"Me\"}},\"createdDate\":\"2026-01-04T00:00:00Z\"}}'\n;;",
            capture.display()
        ));
        let tracker = tracker(&bin, &script)?;
        let comment = tracker
            .comment("7", " secret words ", &CancellationToken::new())
            .await?;
        assert_eq!(comment.body, "secret words");
        assert_eq!(comment.author.as_deref(), Some("Me"));
        let calls = bin.calls("az");
        assert!(
            calls
                .iter()
                .flatten()
                .all(|arg| !arg.contains("secret words"))
        );
        let call = calls.last().ok_or("no call")?;
        assert!(has_pair(call, "--http-method", "POST"));
        let sent: Value = serde_json::from_str(&std::fs::read_to_string(&capture)?)?;
        assert_eq!(sent["text"], "secret words");
        let file = call
            .windows(2)
            .find(|w| w[0] == "--in-file")
            .map(|w| w[1].clone())
            .ok_or("no in-file")?;
        assert!(!Path::new(&file).exists(), "the temp file is deleted");
        assert!(matches!(
            tracker.comment("7", "  ", &CancellationToken::new()).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn transitions_are_the_other_states() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            "*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let moves = tracker.transitions("7", &CancellationToken::new()).await?;
        let names: Vec<&str> = moves.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(names, ["New", "Resolved", "Closed", "Removed"]);
        assert_eq!(moves[2].to.category, IssueStateCategory::Done);
        Ok(())
    }

    #[tokio::test]
    async fn transition_updates_the_state() -> TestResult {
        let bin = Bin::new()?;
        let closed = ITEM.replace("\"Active\"", "\"Closed\"");
        let script = answers(&format!(
            "*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;\n*\"work-item update\"*) cat <<'EOF'\n{closed}\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let cancel = CancellationToken::new();
        let summary = tracker.transition("7", "Closed", &cancel).await?;
        assert_eq!(summary.state.name, "Closed");
        assert_eq!(summary.state.category, IssueStateCategory::Done);
        let update = bin
            .calls("az")
            .into_iter()
            .find(|c| c.get(2).map(String::as_str) == Some("update"))
            .ok_or("no update")?;
        assert!(has_pair(&update, "--state", "Closed"));
        assert!(has_pair(&update, "--id", "7"));
        assert!(matches!(
            tracker.transition("7", "Nonsense", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(matches!(
            tracker.transition("7", "Active", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn create_files_the_item_and_sets_the_body_from_a_file() -> TestResult {
        let bin = Bin::new()?;
        let capture = bin.path().join("patch.json");
        let created = ITEM.replace("\"id\":7", "\"id\":9");
        let script = answers(&format!(
            "*\"work-item create\"*) cat <<'EOF'\n{created}\nEOF\n;;\n*PATCH*) for a in \"$@\"; do if [ \"$prev\" = \"--in-file\" ]; then cat \"$a\" > '{}'; fi; prev=\"$a\"; done\necho '{{}}'\n;;",
            capture.display()
        ));
        let tracker = tracker(&bin, &script)?;
        let summary = tracker
            .create(
                &NewIssue {
                    title: " Crash on launch ".to_owned(),
                    body: "Hidden body text".to_owned(),
                    labels: vec!["bug".to_owned(), "ui".to_owned()],
                    assignees: vec!["alice@example.com".to_owned()],
                },
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(summary.key, "9");
        let calls = bin.calls("az");
        let create = calls
            .iter()
            .find(|c| c.get(2).map(String::as_str) == Some("create"))
            .ok_or("no create")?;
        assert!(has_pair(create, "--type", "Issue"));
        assert!(has_pair(create, "--title", "Crash on launch"));
        assert!(has_pair(create, "--project", "My Proj"));
        assert!(has_pair(create, "--fields", "System.Tags=bug; ui"));
        assert!(has_pair(create, "--assigned-to", "alice@example.com"));
        assert!(
            calls
                .iter()
                .flatten()
                .all(|arg| !arg.contains("Hidden body text"))
        );
        let patch: Value = serde_json::from_str(&std::fs::read_to_string(&capture)?)?;
        assert_eq!(patch[0]["path"], "/fields/System.Description");
        assert_eq!(patch[0]["value"], "Hidden body text");
        assert!(matches!(
            tracker
                .create(&NewIssue::default(), &CancellationToken::new())
                .await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }
}
