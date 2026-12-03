//! Jira Cloud through its REST API v3, signed in with an Atlassian email and API token from the
//! secret store.
//!
//! A tracker is bound to one site (`acme.atlassian.net`) and one project (its key, `ENG`):
//! listings are that project's issues, new issues are filed there, and transitions are the
//! workflow moves Jira offers for the issue. Descriptions and comments are Atlassian Document
//! Format (ADF) JSON; [`adf_to_text`] and [`text_to_adf`] convert to and from plain text.

use std::sync::Arc;

use ot_agents::secrets::SecretStore;
use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueState, IssueStateCategory, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, JiraProject, NewIssue, RepositoryId,
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::credentials::{self, TrackerCredential};
use crate::{BoxFuture, IssueError, IssueTracker, checked_new_issue, comment_body, http};

/// The fields every listed issue is read with.
const SUMMARY_FIELDS: &str = "summary,status,assignee,labels,updated";

/// One project's issues in Jira Cloud.
#[derive(Debug)]
pub struct JiraTracker {
    secrets: Arc<dyn SecretStore>,
    repository: Option<RepositoryId>,
    /// The site's host (`acme.atlassian.net`), which the saved login is filed under.
    site: String,
    /// The project's key (`ENG`); empty for an account-level tracker that only lists projects.
    project: String,
    /// `https://<site>` unless a test points it elsewhere.
    base_url: String,
}

/// Escape `text` for the inside of a JQL string literal.
fn jql_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The JQL for a listing of `project`'s issues.
fn jql(project: &str, filter: &IssueFilter) -> String {
    let mut clauses = vec![format!("project = \"{}\"", jql_escape(project))];
    match filter.state {
        IssueStateFilter::Open => clauses.push("statusCategory != Done".to_owned()),
        IssueStateFilter::Closed => clauses.push("statusCategory = Done".to_owned()),
        IssueStateFilter::All => {}
    }
    match filter.assignee() {
        Some("@me") => clauses.push("assignee = currentUser()".to_owned()),
        Some(who) => clauses.push(format!("assignee = \"{}\"", jql_escape(who))),
        None => {}
    }
    for label in &filter.labels {
        let label = label.trim();
        if !label.is_empty() {
            clauses.push(format!("labels = \"{}\"", jql_escape(label)));
        }
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        clauses.push(format!("text ~ \"{}\"", jql_escape(query)));
    }
    format!("{} ORDER BY updated DESC", clauses.join(" AND "))
}

/// `text` percent-encoded for a URL path segment or query value.
fn encode(text: &str) -> String {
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

fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer).and_then(Value::as_str)
}

fn owned(value: &Value, pointer: &str) -> Option<String> {
    text(value, pointer).map(str::to_owned)
}

/// What a Jira status means: its status category, except that a done status named like a
/// cancellation is [`IssueStateCategory::Cancelled`].
fn category(category_key: &str, name: &str) -> IssueStateCategory {
    match category_key {
        "indeterminate" => IssueStateCategory::Started,
        "done" => {
            let name = name.to_lowercase();
            if ["cancel", "won't", "wont", "declin"]
                .iter()
                .any(|word| name.contains(word))
            {
                IssueStateCategory::Cancelled
            } else {
                IssueStateCategory::Done
            }
        }
        // "new", "undefined", and anything new.
        _ => IssueStateCategory::Open,
    }
}

/// A status (or a transition's `to`) as a state.
fn state_of(node: &Value) -> IssueState {
    let name = owned(node, "/name").unwrap_or_default();
    IssueState {
        category: category(text(node, "/statusCategory/key").unwrap_or_default(), &name),
        name,
    }
}

/// An issue node as a summary; `base_url` makes its page.
fn summary(base_url: &str, node: &Value) -> Result<IssueSummary, IssueError> {
    let key = owned(node, "/key")
        .ok_or_else(|| IssueError::Failed("Jira returned an issue with no key".to_owned()))?;
    let fields = node.get("fields").unwrap_or(&Value::Null);
    Ok(IssueSummary {
        tracker: IssueTrackerKind::Jira,
        url: format!("{base_url}/browse/{key}"),
        key,
        title: owned(fields, "/summary").unwrap_or_default(),
        state: fields
            .get("status")
            .map(state_of)
            .unwrap_or_else(IssueState::open),
        assignees: owned(fields, "/assignee/displayName").into_iter().collect(),
        labels: fields
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|label| label.as_str().map(str::to_owned))
            .collect(),
        updated_at: owned(fields, "/updated"),
    })
}

fn comment(node: &Value) -> IssueComment {
    IssueComment {
        author: owned(node, "/author/displayName"),
        body: node.get("body").map(adf_to_text).unwrap_or_default(),
        created_at: owned(node, "/created"),
    }
}

/// An issue node read in full.
fn issue(base_url: &str, node: &Value) -> Result<Issue, IssueError> {
    let fields = node.get("fields").unwrap_or(&Value::Null);
    // Jira lists a comment thread oldest first.
    let comments = fields
        .pointer("/comment/comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(comment)
        .collect();
    Ok(Issue {
        summary: summary(base_url, node)?,
        body: fields
            .get("description")
            .map(adf_to_text)
            .unwrap_or_default(),
        author: owned(fields, "/reporter/displayName"),
        created_at: owned(fields, "/created"),
        comments,
    })
}

/// The transitions a `/transitions` response lists.
fn transitions_of(body: &Value) -> Vec<IssueTransition> {
    body.get("transitions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let to = node.get("to")?;
            Some(IssueTransition {
                id: owned(node, "/id")?,
                name: owned(node, "/name").unwrap_or_default(),
                to: state_of(to),
            })
        })
        .collect()
}

/// What Jira said went wrong, from its `errorMessages` or `errors` body.
fn failure(status: StatusCode, body: &Value) -> IssueError {
    let message = text(body, "/errorMessages/0")
        .map(str::to_owned)
        .or_else(|| {
            let errors = body.get("errors")?.as_object()?;
            let all: Vec<&str> = errors.values().filter_map(Value::as_str).collect();
            (!all.is_empty()).then(|| all.join("; "))
        });
    IssueError::Failed(match message {
        Some(message) => format!("Jira: {message}"),
        None => format!("Jira answered {}", status.as_u16()),
    })
}

/// Whether an ADF node is inline content (it flows within a line).
fn is_inline(node: &Value) -> bool {
    matches!(
        text(node, "/type"),
        Some("text" | "hardBreak" | "mention" | "inlineCard" | "emoji" | "status" | "date")
    )
}

fn children(node: &Value) -> &[Value] {
    node.get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Every child rendered, the empty ones dropped, joined by `separator`.
fn join_children(node: &Value, separator: &str) -> String {
    children(node)
        .iter()
        .map(render)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

/// `body` as a list item: `marker` on its first line, the rest indented under it.
fn list_item(marker: &str, body: &str) -> String {
    let indent = " ".repeat(marker.len());
    let mut lines = body.lines();
    let mut out = format!("{marker}{}", lines.next().unwrap_or_default());
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(&indent);
        }
        out.push_str(line);
    }
    out
}

fn render(node: &Value) -> String {
    let attr = |name: &str| node.pointer(&format!("/attrs/{name}"));
    match text(node, "/type").unwrap_or_default() {
        "text" => owned(node, "/text").unwrap_or_default(),
        "hardBreak" => "\n".to_owned(),
        "mention" => owned(node, "/attrs/text").unwrap_or_else(|| "@someone".to_owned()),
        "inlineCard" => owned(node, "/attrs/url").unwrap_or_default(),
        "emoji" => owned(node, "/attrs/text")
            .or_else(|| owned(node, "/attrs/shortName"))
            .unwrap_or_default(),
        "paragraph" => join_children(node, ""),
        "heading" => {
            let level = attr("level")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 6);
            format!("{} {}", "#".repeat(level as usize), join_children(node, ""))
        }
        "bulletList" => children(node)
            .iter()
            .map(|item| list_item("- ", &render(item)))
            .collect::<Vec<_>>()
            .join("\n"),
        "orderedList" => {
            let start = attr("order").and_then(Value::as_u64).unwrap_or(1);
            children(node)
                .iter()
                .zip(start..)
                .map(|(item, number)| list_item(&format!("{number}. "), &render(item)))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "listItem" => join_children(node, "\n"),
        "codeBlock" => {
            let language = attr("language").and_then(Value::as_str).unwrap_or_default();
            format!("```{language}\n{}\n```", join_children(node, ""))
        }
        "blockquote" => join_children(node, "\n\n")
            .lines()
            .map(|line| {
                if line.is_empty() {
                    ">".to_owned()
                } else {
                    format!("> {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "doc" => join_children(node, "\n\n"),
        // Panels, tables, media, and anything new: read what is inside.
        _ => {
            if children(node).iter().all(is_inline) {
                join_children(node, "")
            } else {
                join_children(node, "\n\n")
            }
        }
    }
}

/// An ADF document (or any node of one) as plain text: blocks separated by blank lines, list
/// items as `- ` and `1. `. A bare string (an older, non-ADF description) is returned as is.
#[must_use]
pub(crate) fn adf_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(_) => render(value).trim().to_owned(),
        _ => String::new(),
    }
}

/// Plain text as an ADF document: one paragraph per blank-line-separated block, a hard break for
/// each single newline.
#[must_use]
pub(crate) fn text_to_adf(text: &str) -> Value {
    let text = text.replace("\r\n", "\n");
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    for line in text.lines() {
        if line.trim().is_empty() {
            if blocks.last().is_some_and(|block| !block.is_empty()) {
                blocks.push(Vec::new());
            }
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    let paragraphs: Vec<Value> = blocks
        .iter()
        .filter(|block| !block.is_empty())
        .map(|block| {
            let mut content = Vec::new();
            for (at, line) in block.iter().enumerate() {
                if at > 0 {
                    content.push(json!({ "type": "hardBreak" }));
                }
                content.push(json!({ "type": "text", "text": line }));
            }
            json!({ "type": "paragraph", "content": content })
        })
        .collect();
    json!({ "type": "doc", "version": 1, "content": paragraphs })
}

impl JiraTracker {
    /// Project `project`'s issues on `site` (`acme.atlassian.net`), signed in with the email and
    /// API token saved for `repository` (or the site's). An empty `project` makes an
    /// account-level tracker, good for [`Self::projects`] only.
    #[must_use]
    pub fn new(
        secrets: Arc<dyn SecretStore>,
        repository: Option<RepositoryId>,
        site: &str,
        project: &str,
    ) -> Self {
        let site = site.trim().to_owned();
        Self {
            secrets,
            repository,
            base_url: format!("https://{site}"),
            site,
            project: project.trim().to_owned(),
        }
    }

    /// The same tracker talking to `url` instead of `https://<site>` (tests point it at a local
    /// server).
    #[must_use]
    pub fn with_base_url(mut self, url: &str) -> Self {
        self.base_url = url.trim_end_matches('/').to_owned();
        self
    }

    fn credential(&self) -> Result<TrackerCredential, IssueError> {
        credentials::read(
            self.secrets.as_ref(),
            IssueTrackerKind::Jira,
            &self.site,
            self.repository,
        )
        .map_err(|err| IssueError::Unavailable(format!("could not read the Jira login: {err}")))?
        .ok_or_else(|| {
            IssueError::Unavailable(
                "Jira is not connected: add your email and API token in Issues settings".to_owned(),
            )
        })
    }

    fn require_project(&self) -> Result<(), IssueError> {
        if self.project.is_empty() {
            return Err(IssueError::Unavailable(
                "no Jira project is chosen: pick one in Issues settings".to_owned(),
            ));
        }
        Ok(())
    }

    /// One REST call; its JSON body (`Null` for an empty one). `issue` names the issue the call
    /// is about, so a 404 reads as [`IssueError::NotFound`].
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        issue: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let credential = self.credential()?;
        let mut request = http::client()?
            .request(method, format!("{}{path}", self.base_url))
            .basic_auth(&credential.username, Some(&credential.token))
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = &body {
            request = request.json(body);
        }
        let (status, body) = http::send("Jira", request, cancel).await?;
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(IssueError::Unavailable(
                "Jira refused the login: update it in Issues settings".to_owned(),
            ));
        }
        if status == StatusCode::NOT_FOUND
            && let Some(key) = issue
        {
            return Err(IssueError::NotFound(key.to_owned()));
        }
        if !status.is_success() {
            return Err(failure(status, &body));
        }
        Ok(body)
    }

    /// The path of issue `key`, or [`IssueError::NotFound`] for a blank key.
    fn issue_path(key: &str) -> Result<String, IssueError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(IssueError::NotFound(key.to_owned()));
        }
        Ok(format!("/rest/api/3/issue/{}", encode(key)))
    }

    /// Issue `key` as a summary.
    async fn issue_summary(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let path = format!("{}?fields={SUMMARY_FIELDS}", Self::issue_path(key)?);
        let node = self
            .call(Method::GET, &path, None, Some(key), cancel)
            .await?;
        summary(&self.base_url, &node)
    }

    /// The moves Jira offers issue `key` now.
    async fn transitions_for(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueTransition>, IssueError> {
        let path = format!("{}/transitions", Self::issue_path(key)?);
        let body = self
            .call(Method::GET, &path, None, Some(key), cancel)
            .await?;
        Ok(transitions_of(&body))
    }

    /// The account id of the user an assignee names: `@me` is the signed-in user.
    async fn account_id(
        &self,
        who: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let (path, pointer) = if who == "@me" {
            ("/rest/api/3/myself".to_owned(), "/accountId")
        } else {
            (
                format!("/rest/api/3/user/search?query={}", encode(who)),
                "/0/accountId",
            )
        };
        let body = self.call(Method::GET, &path, None, None, cancel).await?;
        owned(&body, pointer)
            .ok_or_else(|| IssueError::Invalid(format!("Jira has no user {who:?}")))
    }

    /// Every Jira project the saved login can see, for choosing one to bind. Works on a tracker
    /// built with an empty project.
    ///
    /// # Errors
    /// No login saved, a refused login, or Jira unreachable.
    pub async fn projects(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<JiraProject>, IssueError> {
        let body = self
            .call(
                Method::GET,
                "/rest/api/3/project/search?maxResults=100&orderBy=name",
                None,
                None,
                cancel,
            )
            .await?;
        Ok(body
            .get("values")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|node| serde_json::from_value(node.clone()).ok())
            .collect())
    }
}

impl IssueTracker for JiraTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::Jira
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(async move {
            self.require_project()?;
            let body = self
                .call(
                    Method::POST,
                    "/rest/api/3/search/jql",
                    Some(json!({
                        "jql": jql(&self.project, filter),
                        "maxResults": filter.capped_limit(),
                        "fields": ["summary", "status", "assignee", "labels", "updated"],
                    })),
                    None,
                    cancel,
                )
                .await?;
            body.get("issues")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|node| summary(&self.base_url, node))
                .collect()
        })
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let path = format!(
                "{}?fields={SUMMARY_FIELDS},description,reporter,created,comment",
                Self::issue_path(key)?
            );
            let node = self
                .call(Method::GET, &path, None, Some(key), cancel)
                .await?;
            issue(&self.base_url, &node)
        })
    }

    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move {
            let body = comment_body(body)?;
            let path = format!("{}/comment", Self::issue_path(key)?);
            let made = self
                .call(
                    Method::POST,
                    &path,
                    Some(json!({ "body": text_to_adf(body) })),
                    Some(key),
                    cancel,
                )
                .await?;
            let mut made = comment(&made);
            if made.body.is_empty() {
                body.clone_into(&mut made.body);
            }
            Ok(made)
        })
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(async move { self.transitions_for(key, cancel).await })
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            if !self
                .transitions_for(key, cancel)
                .await?
                .iter()
                .any(|candidate| candidate.id == transition)
            {
                return Err(IssueError::Invalid(format!(
                    "{key} cannot make transition {transition:?} from where it is"
                )));
            }
            let path = format!("{}/transitions", Self::issue_path(key)?);
            self.call(
                Method::POST,
                &path,
                Some(json!({ "transition": { "id": transition } })),
                Some(key),
                cancel,
            )
            .await?;
            self.issue_summary(key, cancel).await
        })
    }

    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            let issue = checked_new_issue(issue)?;
            if issue.assignees.len() > 1 {
                return Err(IssueError::Invalid(
                    "a Jira issue has one assignee".to_owned(),
                ));
            }
            if let Some(label) = issue
                .labels
                .iter()
                .find(|label| label.contains(char::is_whitespace))
            {
                return Err(IssueError::Invalid(format!(
                    "Jira labels cannot contain spaces: {label:?}"
                )));
            }
            self.require_project()?;
            let mut fields = json!({
                "project": { "key": self.project },
                "summary": issue.title,
                "issuetype": { "name": "Task" },
            });
            if !issue.labels.is_empty() {
                fields["labels"] = json!(issue.labels);
            }
            if !issue.body.is_empty() {
                fields["description"] = text_to_adf(&issue.body);
            }
            if let Some(who) = issue.assignees.first() {
                fields["assignee"] = json!({ "accountId": self.account_id(who, cancel).await? });
            }
            let created = self
                .call(
                    Method::POST,
                    "/rest/api/3/issue",
                    Some(json!({ "fields": fields })),
                    None,
                    cancel,
                )
                .await?;
            let key = owned(&created, "/key")
                .ok_or_else(|| IssueError::Failed("Jira did not file the issue".to_owned()))?;
            self.issue_summary(&key, cancel).await
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_agents::secrets::MemorySecretStore;

    use super::*;
    use crate::http::mock::Mock;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SITE: &str = "acme.atlassian.net";
    /// `me@acme.com:tok`, base64.
    const BASIC: &str = "Basic bWVAYWNtZS5jb206dG9r";
    const SUMMARY_TARGET: &str =
        "/rest/api/3/issue/ENG-1?fields=summary,status,assignee,labels,updated";

    fn secrets() -> Result<Arc<MemorySecretStore>, Box<dyn std::error::Error>> {
        let secrets = Arc::new(MemorySecretStore::new());
        let reference = credentials::credential_ref(IssueTrackerKind::Jira, SITE, None)
            .ok_or("no credential ref")?;
        secrets.put(
            &reference,
            &TrackerCredential {
                username: "me@acme.com".to_owned(),
                token: "tok".to_owned(),
            }
            .to_secret()?,
        )?;
        Ok(secrets)
    }

    fn tracker(mock: &Mock) -> Result<JiraTracker, Box<dyn std::error::Error>> {
        Ok(JiraTracker::new(secrets()?, None, SITE, "ENG").with_base_url(&mock.url))
    }

    fn node(key: &str, status: (&str, &str)) -> Value {
        json!({
            "id": "10001",
            "key": key,
            "fields": {
                "summary": "Crash on launch",
                "status": { "name": status.0, "statusCategory": { "key": status.1 } },
                "assignee": { "displayName": "Alice" },
                "labels": ["bug"],
                "updated": "2026-12-01T10:00:00.000+0000",
            },
        })
    }

    fn ok(value: &Value) -> (u16, String) {
        (200, value.to_string())
    }

    fn paragraph(text: &str) -> Value {
        json!({ "type": "paragraph", "content": [{ "type": "text", "text": text }] })
    }

    fn doc(content: Vec<Value>) -> Value {
        json!({ "type": "doc", "version": 1, "content": content })
    }

    #[test]
    fn jql_covers_each_filter() {
        assert_eq!(
            jql("ENG", &IssueFilter::default()),
            "project = \"ENG\" AND statusCategory != Done ORDER BY updated DESC"
        );
        let closed = IssueFilter {
            state: IssueStateFilter::Closed,
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &closed),
            "project = \"ENG\" AND statusCategory = Done ORDER BY updated DESC"
        );
        let all = IssueFilter {
            state: IssueStateFilter::All,
            ..IssueFilter::default()
        };
        assert_eq!(jql("ENG", &all), "project = \"ENG\" ORDER BY updated DESC");
        let full = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("@me".to_owned()),
            labels: vec!["bug".to_owned(), "ui".to_owned()],
            query: "crash".to_owned(),
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &full),
            "project = \"ENG\" AND assignee = currentUser() AND labels = \"bug\" AND \
             labels = \"ui\" AND text ~ \"crash\" ORDER BY updated DESC"
        );
        let named = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("Alice".to_owned()),
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &named),
            "project = \"ENG\" AND assignee = \"Alice\" ORDER BY updated DESC"
        );
    }

    #[test]
    fn jql_escapes_quotes_and_backslashes() {
        let filter = IssueFilter {
            state: IssueStateFilter::All,
            query: r#"say "hi" \o/"#.to_owned(),
            labels: vec![r#"a"b"#.to_owned()],
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("E\"NG", &filter),
            r#"project = "E\"NG" AND labels = "a\"b" AND text ~ "say \"hi\" \\o/" ORDER BY updated DESC"#
        );
    }

    #[test]
    fn adf_becomes_text() {
        let adf = doc(vec![
            json!({ "type": "heading", "attrs": { "level": 2 },
                "content": [{ "type": "text", "text": "Title" }] }),
            json!({ "type": "paragraph", "content": [
                { "type": "text", "text": "Hello " },
                { "type": "mention", "attrs": { "id": "1", "text": "@Alice" } },
                { "type": "hardBreak" },
                { "type": "text", "text": "see " },
                { "type": "inlineCard", "attrs": { "url": "https://x.example/1" } },
            ] }),
            json!({ "type": "bulletList", "content": [
                { "type": "listItem", "content": [paragraph("one")] },
                { "type": "listItem", "content": [paragraph("two"),
                    { "type": "bulletList", "content": [
                        { "type": "listItem", "content": [paragraph("nested")] }] }] },
            ] }),
            json!({ "type": "orderedList", "attrs": { "order": 3 }, "content": [
                { "type": "listItem", "content": [paragraph("third")] },
                { "type": "listItem", "content": [paragraph("fourth")] },
            ] }),
            json!({ "type": "codeBlock", "attrs": { "language": "rust" },
                "content": [{ "type": "text", "text": "let x = 1;" }] }),
            json!({ "type": "blockquote", "content": [paragraph("quoted"), paragraph("more")] }),
            json!({ "type": "panel", "content": [paragraph("inside a panel")] }),
        ]);
        assert_eq!(
            adf_to_text(&adf),
            "## Title\n\n\
             Hello @Alice\nsee https://x.example/1\n\n\
             - one\n- two\n  - nested\n\n\
             3. third\n4. fourth\n\n\
             ```rust\nlet x = 1;\n```\n\n\
             > quoted\n>\n> more\n\n\
             inside a panel"
        );
        assert_eq!(adf_to_text(&Value::Null), "");
        assert_eq!(adf_to_text(&json!("plain")), "plain");
    }

    #[test]
    fn text_becomes_adf() {
        assert_eq!(
            text_to_adf("one\ntwo\n\n\nthree"),
            doc(vec![
                json!({ "type": "paragraph", "content": [
                    { "type": "text", "text": "one" },
                    { "type": "hardBreak" },
                    { "type": "text", "text": "two" },
                ] }),
                paragraph("three"),
            ])
        );
        let round = adf_to_text(&text_to_adf("one\ntwo\n\nthree"));
        assert_eq!(round, "one\ntwo\n\nthree");
    }

    #[test]
    fn status_categories_map() {
        for (key, name, want) in [
            ("new", "To Do", IssueStateCategory::Open),
            ("indeterminate", "In Progress", IssueStateCategory::Started),
            ("done", "Done", IssueStateCategory::Done),
            ("done", "Cancelled", IssueStateCategory::Cancelled),
            ("done", "Won't Do", IssueStateCategory::Cancelled),
            ("done", "Wont fix", IssueStateCategory::Cancelled),
            ("done", "Declined", IssueStateCategory::Cancelled),
            ("indeterminate", "Cancelling", IssueStateCategory::Started),
            ("undefined", "Weird", IssueStateCategory::Open),
        ] {
            assert_eq!(category(key, name), want, "{key} {name}");
        }
    }

    #[test]
    fn percent_encoding_keeps_only_unreserved() {
        assert_eq!(encode("a b&c@d.com~"), "a%20b%26c%40d.com~");
    }

    #[tokio::test]
    async fn list_sends_basic_auth_and_the_jql() -> TestResult {
        let mock =
            Mock::start(|_| ok(&json!({ "issues": [node("ENG-1", ("To Do", "new"))] }))).await?;
        let issues = tracker(&mock)?
            .list(&IssueFilter::default(), &CancellationToken::new())
            .await?;
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].key, "ENG-1");
        assert_eq!(issues[0].title, "Crash on launch");
        assert_eq!(issues[0].state.category, IssueStateCategory::Open);
        assert_eq!(issues[0].assignees, vec!["Alice"]);
        assert_eq!(issues[0].labels, vec!["bug"]);
        assert_eq!(issues[0].url, format!("{}/browse/ENG-1", mock.url));
        assert_eq!(
            issues[0].updated_at.as_deref(),
            Some("2026-12-01T10:00:00.000+0000")
        );
        let seen = mock.seen();
        assert_eq!(
            (seen[0].method.as_str(), seen[0].target.as_str()),
            ("POST", "/rest/api/3/search/jql")
        );
        assert_eq!(seen[0].authorization.as_deref(), Some(BASIC));
        assert_eq!(
            seen[0].json(),
            json!({
                "jql": "project = \"ENG\" AND statusCategory != Done ORDER BY updated DESC",
                "maxResults": 50,
                "fields": ["summary", "status", "assignee", "labels", "updated"],
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_the_adf_description_and_comments() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-1", ("In Progress", "indeterminate"));
            issue["fields"]["description"] = doc(vec![paragraph("It crashes.")]);
            issue["fields"]["reporter"] = json!({ "displayName": "Bob" });
            issue["fields"]["created"] = json!("2026-11-30T09:00:00.000+0000");
            issue["fields"]["comment"] = json!({ "comments": [
                { "author": { "displayName": "Carol" }, "body": doc(vec![paragraph("first")]),
                  "created": "2026-12-01T00:00:00.000+0000" },
                { "author": { "displayName": "Dan" }, "body": doc(vec![paragraph("second")]),
                  "created": "2026-12-02T00:00:00.000+0000" },
            ] });
            ok(&issue)
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-1", &CancellationToken::new())
            .await?;
        assert_eq!(issue.summary.state.category, IssueStateCategory::Started);
        assert_eq!(issue.body, "It crashes.");
        assert_eq!(issue.author.as_deref(), Some("Bob"));
        assert_eq!(
            issue.created_at.as_deref(),
            Some("2026-11-30T09:00:00.000+0000")
        );
        let comments: Vec<_> = issue
            .comments
            .iter()
            .map(|c| (c.author.as_deref(), c.body.as_str()))
            .collect();
        assert_eq!(
            comments,
            [(Some("Carol"), "first"), (Some("Dan"), "second")]
        );
        assert_eq!(
            mock.seen()[0].target,
            "/rest/api/3/issue/ENG-1?fields=summary,status,assignee,labels,updated,\
             description,reporter,created,comment"
        );
        Ok(())
    }

    #[tokio::test]
    async fn comment_posts_an_adf_body() -> TestResult {
        let mock = Mock::start(|_| {
            (
                201,
                json!({ "id": "1", "author": { "displayName": "Me" },
                    "body": doc(vec![paragraph("On it")]),
                    "created": "2026-12-03T00:00:00.000+0000" })
                .to_string(),
            )
        })
        .await?;
        let made = tracker(&mock)?
            .comment("ENG-1", "  On it ", &CancellationToken::new())
            .await?;
        assert_eq!(made.author.as_deref(), Some("Me"));
        assert_eq!(made.body, "On it");
        let seen = mock.seen();
        assert_eq!(
            (seen[0].method.as_str(), seen[0].target.as_str()),
            ("POST", "/rest/api/3/issue/ENG-1/comment")
        );
        assert_eq!(
            seen[0].json(),
            json!({ "body": doc(vec![paragraph("On it")]) })
        );
        Ok(())
    }

    fn transitions_body() -> Value {
        json!({ "transitions": [
            { "id": "11", "name": "Start progress",
              "to": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } } },
            { "id": "31", "name": "Close",
              "to": { "name": "Won't Do", "statusCategory": { "key": "done" } } },
        ] })
    }

    #[tokio::test]
    async fn transitions_map_to_states() -> TestResult {
        let mock = Mock::start(|_| ok(&transitions_body())).await?;
        let moves = tracker(&mock)?
            .transitions("ENG-1", &CancellationToken::new())
            .await?;
        assert_eq!(mock.seen()[0].target, "/rest/api/3/issue/ENG-1/transitions");
        let got: Vec<_> = moves
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str(), t.to.category))
            .collect();
        assert_eq!(
            got,
            [
                ("11", "Start progress", IssueStateCategory::Started),
                ("31", "Close", IssueStateCategory::Cancelled),
            ]
        );
        assert_eq!(moves[1].to.name, "Won't Do");
        Ok(())
    }

    #[tokio::test]
    async fn transition_posts_a_listed_id_and_returns_the_summary() -> TestResult {
        let mock = Mock::start(|seen| match (seen.method.as_str(), seen.target.as_str()) {
            ("GET", "/rest/api/3/issue/ENG-1/transitions") => ok(&transitions_body()),
            ("POST", "/rest/api/3/issue/ENG-1/transitions") => (204, String::new()),
            _ => ok(&node("ENG-1", ("In Progress", "indeterminate"))),
        })
        .await?;
        let moved = tracker(&mock)?
            .transition("ENG-1", "11", &CancellationToken::new())
            .await?;
        assert_eq!(moved.state.category, IssueStateCategory::Started);
        let seen = mock.seen();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1].method, "POST");
        assert_eq!(seen[1].json(), json!({ "transition": { "id": "11" } }));
        assert_eq!(seen[2].target, SUMMARY_TARGET);
        Ok(())
    }

    #[tokio::test]
    async fn an_unlisted_transition_sends_no_post() -> TestResult {
        let mock = Mock::start(|_| ok(&transitions_body())).await?;
        let err = tracker(&mock)?
            .transition("ENG-1", "99", &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(_))));
        assert!(mock.seen().iter().all(|seen| seen.method == "GET"));
        Ok(())
    }

    #[tokio::test]
    async fn create_resolves_the_assignee_and_sends_labels() -> TestResult {
        let mock = Mock::start(|seen| match (seen.method.as_str(), seen.target.as_str()) {
            ("GET", "/rest/api/3/myself") => ok(&json!({ "accountId": "acc-1" })),
            ("POST", "/rest/api/3/issue") => {
                (201, json!({ "id": "10002", "key": "ENG-9" }).to_string())
            }
            _ => ok(&node("ENG-9", ("To Do", "new"))),
        })
        .await?;
        let created = tracker(&mock)?
            .create(
                &NewIssue {
                    title: "Crash".to_owned(),
                    body: "Steps".to_owned(),
                    labels: vec!["bug".to_owned(), "ui".to_owned()],
                    assignees: vec!["@me".to_owned()],
                },
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(created.key, "ENG-9");
        let seen = mock.seen();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].target, "/rest/api/3/myself");
        assert_eq!(
            seen[1].json(),
            json!({ "fields": {
                "project": { "key": "ENG" },
                "summary": "Crash",
                "issuetype": { "name": "Task" },
                "labels": ["bug", "ui"],
                "description": text_to_adf("Steps"),
                "assignee": { "accountId": "acc-1" },
            } })
        );
        assert_eq!(
            seen[2].target,
            "/rest/api/3/issue/ENG-9?fields=summary,status,assignee,labels,updated"
        );
        Ok(())
    }

    #[tokio::test]
    async fn another_assignee_is_searched_by_name() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target.starts_with("/rest/api/3/user/search") {
                ok(&json!([{ "accountId": "acc-2" }]))
            } else if seen.method == "POST" {
                (201, json!({ "key": "ENG-9" }).to_string())
            } else {
                ok(&node("ENG-9", ("To Do", "new")))
            }
        })
        .await?;
        tracker(&mock)?
            .create(
                &NewIssue {
                    title: "x".to_owned(),
                    assignees: vec!["Al Ice".to_owned()],
                    ..NewIssue::default()
                },
                &CancellationToken::new(),
            )
            .await?;
        let seen = mock.seen();
        assert_eq!(seen[0].target, "/rest/api/3/user/search?query=Al%20Ice");
        assert_eq!(
            seen[1].json()["fields"]["assignee"],
            json!({ "accountId": "acc-2" })
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_label_with_a_space_is_invalid_and_sends_nothing() -> TestResult {
        let mock = Mock::start(|_| ok(&json!({}))).await?;
        let err = tracker(&mock)?
            .create(
                &NewIssue {
                    title: "x".to_owned(),
                    labels: vec!["needs review".to_owned()],
                    ..NewIssue::default()
                },
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(_))));
        assert!(mock.seen().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn no_login_or_a_refused_one_is_unavailable() -> TestResult {
        let mock = Mock::start(|_| (401, "{}".to_owned())).await?;
        let none = JiraTracker::new(Arc::new(MemorySecretStore::new()), None, SITE, "ENG")
            .with_base_url(&mock.url);
        let cancel = CancellationToken::new();
        assert!(matches!(
            none.list(&IssueFilter::default(), &cancel).await,
            Err(IssueError::Unavailable(why)) if why.contains("add your email and API token")
        ));
        assert!(mock.seen().is_empty(), "nothing is sent without a login");
        assert!(matches!(
            tracker(&mock)?.list(&IssueFilter::default(), &cancel).await,
            Err(IssueError::Unavailable(why)) if why.contains("refused")
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_issue_is_not_found() -> TestResult {
        let mock = Mock::start(|_| {
            (
                404,
                json!({ "errorMessages": ["Issue does not exist"], "errors": {} }).to_string(),
            )
        })
        .await?;
        let err = tracker(&mock)?
            .get("ENG-404", &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(IssueError::NotFound(key)) if key == "ENG-404"));
        Ok(())
    }

    #[tokio::test]
    async fn other_failures_carry_jiras_message() -> TestResult {
        let mock = Mock::start(|_| {
            (
                400,
                json!({ "errorMessages": [], "errors": { "labels": "bad label" } }).to_string(),
            )
        })
        .await?;
        let err = tracker(&mock)?
            .list(&IssueFilter::default(), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(IssueError::Failed(why)) if why.contains("bad label")));
        Ok(())
    }

    #[tokio::test]
    async fn projects_are_listed_without_a_bound_project() -> TestResult {
        let mock = Mock::start(|_| {
            ok(&json!({ "values": [
                { "id": "1", "key": "ENG", "name": "Engineering", "self": "x" },
                { "id": "2", "key": "OPS", "name": "Operations" },
            ] }))
        })
        .await?;
        let account = JiraTracker::new(secrets()?, None, SITE, "").with_base_url(&mock.url);
        let projects = account.projects(&CancellationToken::new()).await?;
        let keys: Vec<_> = projects.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["ENG", "OPS"]);
        assert_eq!(projects[0].name, "Engineering");
        assert_eq!(
            mock.seen()[0].target,
            "/rest/api/3/project/search?maxResults=100&orderBy=name"
        );
        Ok(())
    }
}
