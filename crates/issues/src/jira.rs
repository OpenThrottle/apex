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
    Issue, IssueCapabilities, IssueComment, IssueFilter, IssueLabel, IssuePermissions, IssueState,
    IssueStateCategory, IssueStateFilter, IssueSummary, IssueTrackerKind, IssueTransition,
    IssueUser, JiraProject, NewIssue, RepositoryId,
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::credentials::{self, TrackerCredential};
use crate::{
    BoxFuture, IssueError, IssueTracker, checked_assignees, checked_labels, checked_new_issue,
    comment_body, http,
};

/// The fields every listed issue is read with.
const SUMMARY_FIELDS: &str = "summary,status,assignee,labels,updated";

/// Labels per page of the site's label list (Jira's largest).
const LABEL_PAGE: usize = 1000;

/// Users per page of the assignable-user search.
const USER_PAGE: usize = 100;

/// What the Jira adapter can do beyond reading, commenting, moving and filing: the two pickers.
const CAPABILITIES: IssueCapabilities = IssueCapabilities {
    edit_issue: false,
    edit_comment: false,
    delete_issue: false,
    delete_comment: false,
    pin: false,
    hide_comment: false,
    set_assignees: true,
    multiple_assignees: false,
    set_labels: true,
    close_reasons: false,
    issue_types: false,
    milestones: false,
};

/// Jira does not report what the viewer may do: its pickers are offered and a refusal surfaces
/// as the error the tracker gives (OT plan 389a511d, decision b).
const PERMISSIONS: IssuePermissions = IssuePermissions {
    can_update: false,
    can_delete: false,
    can_minimize: false,
    can_pin: false,
    can_set_labels: true,
    can_set_assignees: true,
};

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
        reason: None,
    }
}

/// The avatar to draw for a user: the 48x48 one, else the largest `WxH` Jira sent.
fn avatar(node: &Value) -> Option<String> {
    let urls = node.get("avatarUrls")?.as_object()?;
    let size = |key: &String| {
        key.split('x')
            .next()
            .and_then(|width| width.parse::<u32>().ok())
            .unwrap_or(0)
    };
    urls.get("48x48")
        .or_else(|| {
            urls.iter()
                .max_by_key(|(key, _)| size(key))
                .map(|(_, url)| url)
        })
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
}

/// A Jira user node: the account id Jira assigns by, the display name as the login.
fn user(node: &Value) -> Option<IssueUser> {
    let login = owned(node, "/displayName").filter(|name| !name.is_empty());
    let id = owned(node, "/accountId").filter(|id| !id.is_empty());
    let (id, login) = match (id, login) {
        (Some(id), Some(login)) => (id, login),
        (Some(id), None) => (id.clone(), id),
        (None, Some(login)) => (login.clone(), login),
        (None, None) => return None,
    };
    Some(IssueUser {
        id,
        login,
        // Jira has one display name: nothing distinct to add.
        name: None,
        avatar_url: avatar(node),
    })
}

/// Whether `who` is an account id (24 hex digits, or `<digits>:<uuid>`) rather than a name or
/// email to look up.
fn is_account_id(who: &str) -> bool {
    let hex = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_hexdigit());
    if who.len() == 24 && hex(who) {
        return true;
    }
    who.split_once(':').is_some_and(|(site, id)| {
        !site.is_empty()
            && site.chars().all(|c| c.is_ascii_digit())
            && id.len() == 36
            && id.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
    })
}

/// `names` as Jira labels: trimmed and de-duplicated, or [`IssueError::Invalid`] naming the first
/// with a space (Jira splits a label there).
fn jira_labels(names: &[String]) -> Result<Vec<String>, IssueError> {
    let labels = checked_labels(names);
    if let Some(label) = labels
        .iter()
        .find(|label| label.contains(char::is_whitespace))
    {
        return Err(IssueError::Invalid(format!(
            "Jira labels cannot contain spaces: {label:?}"
        )));
    }
    Ok(labels)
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
        assignees: fields.get("assignee").and_then(user).into_iter().collect(),
        labels: fields
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|label| label.as_str().map(IssueLabel::named))
            .collect(),
        updated_at: owned(fields, "/updated"),
    })
}

fn comment(node: &Value) -> IssueComment {
    IssueComment {
        author: owned(node, "/author/displayName"),
        body: node.get("body").map(adf_to_text).unwrap_or_default(),
        created_at: owned(node, "/created"),
        ..IssueComment::default()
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
        body: fields
            .get("description")
            .map(adf_to_text)
            .unwrap_or_default(),
        author: owned(fields, "/reporter/displayName"),
        created_at: owned(fields, "/created"),
        comments,
        capabilities: CAPABILITIES,
        permissions: PERMISSIONS,
        ..Issue::new(summary(base_url, node)?)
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
        if status == StatusCode::UNAUTHORIZED {
            return Err(IssueError::Unavailable(
                "Jira refused the login: update it in Issues settings".to_owned(),
            ));
        }
        if status == StatusCode::FORBIDDEN {
            return Err(IssueError::Unavailable(
                "Jira refused this: the signed-in account may not do that in this project, or \
                 the login is out of date (update it in Issues settings)"
                    .to_owned(),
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

    /// The account id of the user an assignee names: an account id as is, `@me` the signed-in user,
    /// anything else a name or email to look up.
    async fn account_id(
        &self,
        who: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        if is_account_id(who) {
            return Ok(who.to_owned());
        }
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

    /// Issue `key` as it reads now, after a write.
    async fn reread(&self, key: &str, cancel: &CancellationToken) -> Result<Issue, IssueError> {
        self.get(key, cancel).await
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

    fn capabilities(&self) -> IssueCapabilities {
        CAPABILITIES
    }

    fn labels<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueLabel>, IssueError>> {
        Box::pin(async move {
            // The site's labels: Jira has no per-project list, and no colour or description.
            let mut labels: Vec<IssueLabel> = Vec::new();
            let mut start = 0;
            loop {
                let path = format!("/rest/api/3/label?startAt={start}&maxResults={LABEL_PAGE}");
                let body = self.call(Method::GET, &path, None, None, cancel).await?;
                let page: Vec<&str> = body
                    .get("values")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                labels.extend(page.iter().map(|name| IssueLabel::named(*name)));
                let last = body.get("isLast").and_then(Value::as_bool).unwrap_or(true);
                if last || page.is_empty() {
                    break;
                }
                start += page.len();
            }
            labels.sort_by_key(|label| label.name.to_lowercase());
            Ok(labels)
        })
    }

    fn assignable_users<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueUser>, IssueError>> {
        Box::pin(async move {
            self.require_project()?;
            let mut users: Vec<IssueUser> = Vec::new();
            let mut start = 0;
            loop {
                let path = format!(
                    "/rest/api/3/user/assignable/search?project={}&startAt={start}&maxResults={USER_PAGE}",
                    encode(&self.project)
                );
                let body = self.call(Method::GET, &path, None, None, cancel).await?;
                let nodes = body.as_array().map(Vec::as_slice).unwrap_or_default();
                // People only: apps and deactivated accounts cannot be assigned from a picker.
                users.extend(
                    nodes
                        .iter()
                        .filter(|node| {
                            node.get("active").and_then(Value::as_bool) != Some(false)
                                && text(node, "/accountType") != Some("app")
                        })
                        .filter_map(user),
                );
                // A bare array has no last-page flag: a short page is the end.
                if nodes.len() < USER_PAGE {
                    break;
                }
                start += nodes.len();
            }
            users.sort_by_key(|user| user.login.to_lowercase());
            Ok(users)
        })
    }

    fn set_labels<'a>(
        &'a self,
        key: &'a str,
        labels: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let labels = jira_labels(labels)?;
            let path = Self::issue_path(key)?;
            self.call(
                Method::PUT,
                &path,
                Some(json!({ "fields": { "labels": labels } })),
                Some(key),
                cancel,
            )
            .await?;
            self.reread(key, cancel).await
        })
    }

    fn set_assignees<'a>(
        &'a self,
        key: &'a str,
        assignees: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let wanted = checked_assignees(assignees, CAPABILITIES, IssueTrackerKind::Jira)?;
            let path = format!("{}/assignee", Self::issue_path(key)?);
            // A null account id clears the assignee.
            let account = match wanted.first() {
                Some(who) if who == "@me" => json!(self.account_id(who, cancel).await?),
                Some(id) => json!(id),
                None => Value::Null,
            };
            self.call(
                Method::PUT,
                &path,
                Some(json!({ "accountId": account })),
                Some(key),
                cancel,
            )
            .await?;
            self.reread(key, cancel).await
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
            let assignees =
                checked_assignees(&issue.assignees, CAPABILITIES, IssueTrackerKind::Jira)?;
            let labels = jira_labels(&issue.labels)?;
            self.require_project()?;
            let mut fields = json!({
                "project": { "key": self.project },
                "summary": issue.title,
                "issuetype": { "name": "Task" },
            });
            if !labels.is_empty() {
                fields["labels"] = json!(labels);
            }
            if !issue.body.is_empty() {
                fields["description"] = text_to_adf(&issue.body);
            }
            if let Some(who) = assignees.first() {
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

    fn user_node(id: &str, name: &str) -> Value {
        json!({ "accountId": id, "displayName": name, "accountType": "atlassian", "active": true,
            "avatarUrls": { "16x16": "https://img/16", "48x48": "https://img/48",
                "32x32": "https://img/32" } })
    }

    /// The mock for a write: 204 to the PUT, then the issue read back.
    fn write_mock(seen: &crate::http::mock::Seen) -> (u16, String) {
        if seen.method == "PUT" {
            (204, String::new())
        } else {
            ok(&node("ENG-1", ("To Do", "new")))
        }
    }

    #[test]
    fn users_carry_account_id_and_the_48px_avatar() {
        let user = user(&user_node("acc-1", "Alice")).unwrap_or_else(|| IssueUser::named("?"));
        assert_eq!(user.id, "acc-1");
        assert_eq!(user.login, "Alice");
        assert_eq!(user.name, None);
        assert_eq!(user.avatar_url.as_deref(), Some("https://img/48"));
        let big = json!({ "accountId": "a", "displayName": "B",
            "avatarUrls": { "16x16": "https://img/16", "128x128": "https://img/128" } });
        assert_eq!(
            avatar(&big).as_deref(),
            Some("https://img/128"),
            "the largest when there is no 48x48"
        );
        assert_eq!(avatar(&json!({})), None);
        assert!(super::user(&json!({})).is_none());
    }

    #[test]
    fn account_ids_are_told_from_names() {
        assert!(is_account_id("5b10ac8d82e05b22cc7d4ef5"));
        assert!(is_account_id("712020:0b8f6c1e-1c2d-4e3f-8a9b-0c1d2e3f4a5b"));
        assert!(!is_account_id("Alice"));
        assert!(!is_account_id("alice@acme.com"));
        assert!(!is_account_id("@me"));
    }

    #[test]
    fn capabilities_are_the_two_pickers_with_one_assignee() {
        let tracker = JiraTracker::new(Arc::new(MemorySecretStore::new()), None, SITE, "ENG");
        let caps = tracker.capabilities();
        assert!(caps.set_labels && caps.set_assignees && !caps.multiple_assignees);
        assert_eq!(
            IssueCapabilities {
                set_labels: false,
                set_assignees: false,
                ..caps
            },
            IssueCapabilities::default()
        );
    }

    #[tokio::test]
    async fn get_maps_the_assignee_and_capabilities() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-1", ("To Do", "new"));
            issue["fields"]["assignee"] = user_node("acc-1", "Alice");
            ok(&issue)
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-1", &CancellationToken::new())
            .await?;
        assert_eq!(issue.summary.assignees.len(), 1);
        assert_eq!(issue.summary.assignees[0].id, "acc-1");
        assert_eq!(issue.summary.labels, vec![IssueLabel::named("bug")]);
        assert!(issue.capabilities.set_labels && issue.capabilities.set_assignees);
        assert!(!issue.capabilities.edit_issue);
        // The tracker reports no permissions, so the pickers are offered (decision b).
        assert!(issue.permissions.can_set_labels && issue.permissions.can_set_assignees);
        assert!(!issue.permissions.can_update && !issue.permissions.can_delete);
        Ok(())
    }

    #[tokio::test]
    async fn labels_page_until_the_last() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target.contains("startAt=0") {
                ok(&json!({ "values": ["ui", "Bug"], "isLast": false, "startAt": 0 }))
            } else {
                ok(&json!({ "values": ["alpha"], "isLast": true, "startAt": 2 }))
            }
        })
        .await?;
        let labels = tracker(&mock)?.labels(&CancellationToken::new()).await?;
        let names: Vec<_> = labels.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Bug", "ui"]);
        assert!(
            labels
                .iter()
                .all(|l| l.color.is_none() && l.description.is_none())
        );
        let seen = mock.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].method, "GET");
        assert_eq!(
            seen[0].target,
            "/rest/api/3/label?startAt=0&maxResults=1000"
        );
        assert_eq!(
            seen[1].target,
            "/rest/api/3/label?startAt=2&maxResults=1000"
        );
        assert_eq!(seen[0].authorization.as_deref(), Some(BASIC));
        Ok(())
    }

    #[tokio::test]
    async fn assignable_users_page_until_a_short_page() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target.contains("startAt=0") {
                let full: Vec<Value> = (0..USER_PAGE)
                    .map(|n| user_node(&format!("acc-{n:03}"), &format!("user {n:03}")))
                    .collect();
                ok(&Value::Array(full))
            } else {
                let mut bot = user_node("app-1", "Some Bot");
                bot["accountType"] = json!("app");
                let mut gone = user_node("acc-gone", "Gone");
                gone["active"] = json!(false);
                ok(&json!([user_node("acc-999", "Aaron"), bot, gone]))
            }
        })
        .await?;
        let users = tracker(&mock)?
            .assignable_users(&CancellationToken::new())
            .await?;
        assert_eq!(users.len(), USER_PAGE + 1);
        assert_eq!(users[0].login, "Aaron", "sorted by login");
        assert!(users.iter().all(|u| u.id != "app-1" && u.id != "acc-gone"));
        let seen = mock.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[0].target,
            "/rest/api/3/user/assignable/search?project=ENG&startAt=0&maxResults=100"
        );
        assert_eq!(
            seen[1].target,
            "/rest/api/3/user/assignable/search?project=ENG&startAt=100&maxResults=100"
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_labels_puts_the_whole_set_and_reads_back() -> TestResult {
        let mock = Mock::start(write_mock).await?;
        let issue = tracker(&mock)?
            .set_labels(
                "ENG-1",
                &["ui".to_owned(), " bug ".to_owned(), "ui".to_owned()],
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(issue.summary.key, "ENG-1");
        let seen = mock.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].method, "PUT");
        assert_eq!(seen[0].target, "/rest/api/3/issue/ENG-1");
        assert_eq!(
            seen[0].json(),
            json!({ "fields": { "labels": ["ui", "bug"] } })
        );
        assert_eq!(seen[1].method, "GET");
        assert!(
            seen[1]
                .target
                .starts_with("/rest/api/3/issue/ENG-1?fields=")
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_labels_can_clear_them() -> TestResult {
        let mock = Mock::start(write_mock).await?;
        tracker(&mock)?
            .set_labels("ENG-1", &[], &CancellationToken::new())
            .await?;
        assert_eq!(mock.seen()[0].json(), json!({ "fields": { "labels": [] } }));
        Ok(())
    }

    #[tokio::test]
    async fn set_labels_refuses_a_space_and_sends_nothing() -> TestResult {
        let mock = Mock::start(write_mock).await?;
        let err = tracker(&mock)?
            .set_labels(
                "ENG-1",
                &["ok".to_owned(), "two words".to_owned()],
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(why)) if why.contains("two words")));
        assert!(mock.seen().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn set_assignees_sets_one_or_clears() -> TestResult {
        let mock = Mock::start(write_mock).await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        tracker
            .set_assignees("ENG-1", &["acc-1".to_owned()], &cancel)
            .await?;
        tracker.set_assignees("ENG-1", &[], &cancel).await?;
        let puts: Vec<_> = mock
            .seen()
            .into_iter()
            .filter(|s| s.method == "PUT")
            .collect();
        assert_eq!(puts.len(), 2);
        assert!(
            puts.iter()
                .all(|s| s.target == "/rest/api/3/issue/ENG-1/assignee")
        );
        assert_eq!(puts[0].json(), json!({ "accountId": "acc-1" }));
        assert_eq!(puts[1].json(), json!({ "accountId": null }));
        assert_eq!(mock.seen().len(), 4, "each write is read back");
        Ok(())
    }

    #[tokio::test]
    async fn set_assignees_refuses_more_than_one() -> TestResult {
        let mock = Mock::start(write_mock).await?;
        let err = tracker(&mock)?
            .set_assignees(
                "ENG-1",
                &["acc-1".to_owned(), "acc-2".to_owned()],
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(_))));
        assert!(mock.seen().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn writes_map_403_and_404() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target.contains("ENG-9") {
                (404, "{}".to_owned())
            } else {
                (403, "{}".to_owned())
            }
        })
        .await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        let missing = tracker
            .set_assignees("ENG-9", &["acc-1".to_owned()], &cancel)
            .await;
        assert!(matches!(missing, Err(IssueError::NotFound(key)) if key == "ENG-9"));
        let denied = tracker
            .set_labels("ENG-1", &["bug".to_owned()], &cancel)
            .await;
        assert!(matches!(denied,
            Err(IssueError::Unavailable(why)) if why.contains("may not do that")));
        Ok(())
    }

    #[tokio::test]
    async fn create_accepts_an_account_id_as_is() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.method == "POST" {
                ok(&json!({ "key": "ENG-7" }))
            } else {
                ok(&node("ENG-7", ("To Do", "new")))
            }
        })
        .await?;
        tracker(&mock)?
            .create(
                &NewIssue {
                    title: "T".to_owned(),
                    assignees: vec!["5b10ac8d82e05b22cc7d4ef5".to_owned()],
                    ..NewIssue::default()
                },
                &CancellationToken::new(),
            )
            .await?;
        let seen = mock.seen();
        assert_eq!(seen.len(), 2, "no user lookup");
        assert_eq!(
            seen[0].json()["fields"]["assignee"],
            json!({ "accountId": "5b10ac8d82e05b22cc7d4ef5" })
        );
        Ok(())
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
        assert_eq!(issues[0].assignees, vec![IssueUser::named("Alice")]);
        assert_eq!(issues[0].labels, vec![IssueLabel::named("bug")]);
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
