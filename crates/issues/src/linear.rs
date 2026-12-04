//! Linear through its GraphQL API, signed in with a personal API key from the secret store.
//!
//! A tracker is bound to one team (its key, `ENG`): listings are that team's issues, new issues
//! are filed there, and transitions are that team's workflow states.

use std::sync::Arc;

use ot_agents::secrets::SecretStore;
use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueState, IssueStateCategory, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, LinearTeam, NewIssue, RepositoryId,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::credentials::{self, TrackerCredential};
use crate::{BoxFuture, IssueError, IssueTracker, checked_new_issue, comment_body, http};

/// Linear's GraphQL endpoint.
pub const LINEAR_API_URL: &str = "https://api.linear.app/graphql";

/// The fields every listed issue is read with.
const SUMMARY_FIELDS: &str = "id identifier title url updatedAt \
     state { id name type } assignee { displayName } labels { nodes { name } }";

/// One team's issues in Linear.
#[derive(Debug)]
pub struct LinearTracker {
    secrets: Arc<dyn SecretStore>,
    repository: Option<RepositoryId>,
    /// The team's key (`ENG`).
    team: String,
    endpoint: String,
}

/// What a Linear workflow state's `type` means.
fn category(state_type: &str) -> IssueStateCategory {
    match state_type {
        "started" => IssueStateCategory::Started,
        "completed" => IssueStateCategory::Done,
        "canceled" | "cancelled" => IssueStateCategory::Cancelled,
        // triage, backlog, unstarted, and anything new.
        _ => IssueStateCategory::Open,
    }
}

/// The state types a filter keeps, or `None` for every state.
fn state_types(filter: IssueStateFilter) -> Option<&'static [&'static str]> {
    match filter {
        IssueStateFilter::Open => Some(&["triage", "backlog", "unstarted", "started"]),
        IssueStateFilter::Closed => Some(&["completed", "canceled"]),
        IssueStateFilter::All => None,
    }
}

/// The GraphQL `IssueFilter` for a listing of `team`'s issues.
fn issue_filter(team: &str, filter: &IssueFilter) -> Value {
    let mut and = vec![json!({ "team": { "key": { "eq": team } } })];
    if let Some(types) = state_types(filter.state) {
        and.push(json!({ "state": { "type": { "in": types } } }));
    }
    match filter.assignee() {
        Some("@me") => and.push(json!({ "assignee": { "isMe": { "eq": true } } })),
        Some(who) => and.push(json!({ "assignee": { "or": [
            { "displayName": { "eqIgnoreCase": who } },
            { "name": { "eqIgnoreCase": who } },
            { "email": { "eqIgnoreCase": who } },
        ] } })),
        None => {}
    }
    for label in &filter.labels {
        let label = label.trim();
        if !label.is_empty() {
            and.push(json!({ "labels": { "some": { "name": { "eqIgnoreCase": label } } } }));
        }
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        and.push(json!({ "title": { "containsIgnoreCase": query } }));
    }
    json!({ "and": and })
}

fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer).and_then(Value::as_str)
}

fn owned(value: &Value, pointer: &str) -> Option<String> {
    text(value, pointer).map(str::to_owned)
}

fn state_of(node: &Value) -> IssueState {
    IssueState {
        name: owned(node, "/name").unwrap_or_default(),
        category: category(text(node, "/type").unwrap_or_default()),
    }
}

/// An issue node as a summary.
fn summary(node: &Value) -> Result<IssueSummary, IssueError> {
    let key = owned(node, "/identifier")
        .ok_or_else(|| IssueError::Failed("Linear returned an issue with no key".to_owned()))?;
    Ok(IssueSummary {
        tracker: IssueTrackerKind::Linear,
        key,
        title: owned(node, "/title").unwrap_or_default(),
        state: node
            .get("state")
            .map(state_of)
            .unwrap_or_else(IssueState::open),
        assignees: owned(node, "/assignee/displayName").into_iter().collect(),
        labels: node
            .pointer("/labels/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|label| owned(label, "/name"))
            .collect(),
        url: owned(node, "/url").unwrap_or_default(),
        updated_at: owned(node, "/updatedAt"),
    })
}

fn comment(node: &Value) -> IssueComment {
    IssueComment {
        author: owned(node, "/user/displayName"),
        body: owned(node, "/body").unwrap_or_default(),
        created_at: owned(node, "/createdAt"),
    }
}

/// An issue node read in full.
fn issue(node: &Value) -> Result<Issue, IssueError> {
    let mut comments: Vec<IssueComment> = node
        .pointer("/comments/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(comment)
        .collect();
    // RFC 3339 timestamps in one zone sort as text.
    comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(Issue {
        summary: summary(node)?,
        body: owned(node, "/description").unwrap_or_default(),
        author: owned(node, "/creator/displayName"),
        created_at: owned(node, "/createdAt"),
        comments,
    })
}

/// A team's workflow states, in the order Linear shows them.
fn workflow(team: &Value) -> Vec<(String, IssueState)> {
    let mut states: Vec<(f64, String, IssueState)> = team
        .pointer("/states/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|node| {
            Some((
                node.get("position").and_then(Value::as_f64).unwrap_or(0.0),
                owned(node, "/id")?,
                state_of(node),
            ))
        })
        .collect();
    states.sort_by(|a, b| a.0.total_cmp(&b.0));
    states
        .into_iter()
        .map(|(_, id, state)| (id, state))
        .collect()
}

/// The moves out of the state with id `current`: every other state of the team's workflow.
fn transitions_from(current: &str, states: &[(String, IssueState)]) -> Vec<IssueTransition> {
    states
        .iter()
        .filter(|(id, _)| id != current)
        .map(|(id, state)| IssueTransition {
            id: id.clone(),
            name: state.name.clone(),
            to: state.clone(),
        })
        .collect()
}

impl LinearTracker {
    /// The team `team`'s issues, signed in with the API key saved for `repository` (or the
    /// account's).
    #[must_use]
    pub fn new(
        secrets: Arc<dyn SecretStore>,
        repository: Option<RepositoryId>,
        team: &str,
    ) -> Self {
        Self {
            secrets,
            repository,
            team: team.trim().to_owned(),
            endpoint: LINEAR_API_URL.to_owned(),
        }
    }

    /// The same tracker talking to `endpoint` instead of Linear's (tests point it at a local
    /// server).
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: &str) -> Self {
        endpoint.clone_into(&mut self.endpoint);
        self
    }

    fn credential(&self) -> Result<TrackerCredential, IssueError> {
        credentials::read(
            self.secrets.as_ref(),
            IssueTrackerKind::Linear,
            "",
            self.repository,
        )
        .map_err(|err| {
            IssueError::Unavailable(format!("could not read the Linear API key: {err}"))
        })?
        .ok_or_else(|| {
            IssueError::Unavailable(
                "Linear is not connected: add an API key in Issues settings".to_owned(),
            )
        })
    }

    /// Run one GraphQL operation; its `data`.
    async fn graphql(
        &self,
        query: &str,
        variables: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let credential = self.credential()?;
        query_linear(&self.endpoint, &credential.token, query, variables, cancel).await
    }

    async fn team_node(
        &self,
        fields: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let data = self
            .graphql(
                &format!(
                    "query Team($key: String!) {{ teams(filter: {{ key: {{ eq: $key }} }}) \
                     {{ nodes {{ {fields} }} }} }}"
                ),
                json!({ "key": self.team }),
                cancel,
            )
            .await?;
        data.pointer("/teams/nodes/0").cloned().ok_or_else(|| {
            IssueError::Unavailable(format!(
                "Linear has no team {} that this API key can see: choose another in Issues \
                 settings",
                self.team
            ))
        })
    }

    /// Issue `key`'s node with `fields`, or [`IssueError::NotFound`].
    async fn issue_node(
        &self,
        key: &str,
        fields: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(IssueError::NotFound(key.to_owned()));
        }
        let data = self
            .graphql(
                &format!("query Issue($id: String!) {{ issue(id: $id) {{ {fields} }} }}"),
                json!({ "id": key }),
                cancel,
            )
            .await
            .map_err(|err| match err {
                IssueError::Failed(why) if why.to_lowercase().contains("not found") => {
                    IssueError::NotFound(key.to_owned())
                }
                other => other,
            })?;
        data.get("issue")
            .filter(|node| !node.is_null())
            .cloned()
            .ok_or_else(|| IssueError::NotFound(key.to_owned()))
    }

    /// The id of the user an assignee names: `@me` is the signed-in user.
    async fn user_id(&self, who: &str, cancel: &CancellationToken) -> Result<String, IssueError> {
        let (query, variables, pointer) = if who == "@me" {
            (
                "query { viewer { id } }".to_owned(),
                json!({}),
                "/viewer/id",
            )
        } else {
            (
                "query User($who: String!) { users(filter: { or: [\
                 { displayName: { eqIgnoreCase: $who } }, { name: { eqIgnoreCase: $who } }, \
                 { email: { eqIgnoreCase: $who } }] }) { nodes { id } } }"
                    .to_owned(),
                json!({ "who": who }),
                "/users/nodes/0/id",
            )
        };
        let data = self.graphql(&query, variables, cancel).await?;
        owned(&data, pointer)
            .ok_or_else(|| IssueError::Invalid(format!("Linear has no user {who:?}")))
    }

    /// Every Linear team the saved API key can see, for choosing one to bind.
    ///
    /// # Errors
    /// No API key saved, a refused key, or Linear unreachable.
    pub async fn teams(&self, cancel: &CancellationToken) -> Result<Vec<LinearTeam>, IssueError> {
        let data = self
            .graphql(
                "query { teams(first: 250) { nodes { id key name } } }",
                json!({}),
                cancel,
            )
            .await?;
        let mut teams: Vec<LinearTeam> = data
            .pointer("/teams/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|node| serde_json::from_value(node.clone()).ok())
            .collect();
        teams.sort_by_key(|team| team.name.to_lowercase());
        Ok(teams)
    }
}

/// POST one GraphQL operation to `endpoint` with `token`; its `data`, or the first error Linear
/// reports.
async fn query_linear(
    endpoint: &str,
    token: &str,
    query: &str,
    variables: Value,
    cancel: &CancellationToken,
) -> Result<Value, IssueError> {
    let request = http::client()?
        .post(endpoint)
        // A personal API key goes as is, with no scheme.
        .header(reqwest::header::AUTHORIZATION, token)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&json!({ "query": query, "variables": variables }));
    let (status, body) = http::send("Linear", request, cancel).await?;
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(IssueError::Unavailable(
            "Linear refused the API key: update it in Issues settings".to_owned(),
        ));
    }
    if let Some(message) = text(&body, "/errors/0/message") {
        let lower = message.to_lowercase();
        if lower.contains("authentication") || lower.contains("not authenticated") {
            return Err(IssueError::Unavailable(
                "Linear refused the API key: update it in Issues settings".to_owned(),
            ));
        }
        return Err(IssueError::Failed(format!("Linear: {message}")));
    }
    if !status.is_success() {
        return Err(IssueError::Failed(format!(
            "Linear answered {}",
            status.as_u16()
        )));
    }
    body.get("data")
        .filter(|data| !data.is_null())
        .cloned()
        .ok_or_else(|| IssueError::Failed("Linear answered with no data".to_owned()))
}

impl IssueTracker for LinearTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::Linear
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(async move {
            let data = self
                .graphql(
                    &format!(
                        "query Issues($filter: IssueFilter, $first: Int) {{ issues(filter: \
                         $filter, first: $first, orderBy: updatedAt) {{ nodes {{ \
                         {SUMMARY_FIELDS} }} }} }}"
                    ),
                    json!({
                        "filter": issue_filter(&self.team, filter),
                        "first": filter.capped_limit(),
                    }),
                    cancel,
                )
                .await?;
            data.pointer("/issues/nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(summary)
                .collect()
        })
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let node = self
                .issue_node(
                    key,
                    &format!(
                        "{SUMMARY_FIELDS} description createdAt creator {{ displayName }} \
                         comments(first: 100) {{ nodes {{ body createdAt user {{ displayName }} \
                         }} }}"
                    ),
                    cancel,
                )
                .await?;
            issue(&node)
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
            let node = self.issue_node(key, "id", cancel).await?;
            let id = owned(&node, "/id").ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
            let data = self
                .graphql(
                    "mutation Comment($input: CommentCreateInput!) { commentCreate(input: \
                     $input) { success comment { body createdAt user { displayName } } } }",
                    json!({ "input": { "issueId": id, "body": body } }),
                    cancel,
                )
                .await?;
            Ok(data
                .pointer("/commentCreate/comment")
                .map(comment)
                .unwrap_or_else(|| IssueComment {
                    author: None,
                    body: body.to_owned(),
                    created_at: None,
                }))
        })
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(async move {
            let node = self
                .issue_node(
                    key,
                    "state { id } team { states { nodes { id name type position } } }",
                    cancel,
                )
                .await?;
            let current = text(&node, "/state/id").unwrap_or_default();
            let states = node.get("team").map(workflow).unwrap_or_default();
            Ok(transitions_from(current, &states))
        })
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            let node = self
                .issue_node(
                    key,
                    "id state { id name } team { states { nodes { id name type position } } }",
                    cancel,
                )
                .await?;
            let current = text(&node, "/state/id").unwrap_or_default();
            let states = node.get("team").map(workflow).unwrap_or_default();
            if !transitions_from(current, &states)
                .iter()
                .any(|candidate| candidate.id == transition)
            {
                return Err(IssueError::Invalid(format!(
                    "{key} cannot move to state {transition:?} from {}",
                    text(&node, "/state/name").unwrap_or("its current state")
                )));
            }
            let id = owned(&node, "/id").ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
            let data = self
                .graphql(
                    &format!(
                        "mutation Move($id: String!, $input: IssueUpdateInput!) {{ issueUpdate(\
                         id: $id, input: $input) {{ success issue {{ {SUMMARY_FIELDS} }} }} }}"
                    ),
                    json!({ "id": id, "input": { "stateId": transition } }),
                    cancel,
                )
                .await?;
            let issue = data
                .pointer("/issueUpdate/issue")
                .ok_or_else(|| IssueError::Failed(format!("Linear did not move {key}")))?;
            summary(issue)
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
                    "a Linear issue has one assignee".to_owned(),
                ));
            }
            let team = self
                .team_node("id labels(first: 250) { nodes { id name } }", cancel)
                .await?;
            let team_id = owned(&team, "/id").ok_or_else(|| {
                IssueError::Failed("Linear returned a team with no id".to_owned())
            })?;
            let mut label_ids = Vec::new();
            if !issue.labels.is_empty() {
                // A team's labels, plus the workspace's own (which have no team).
                let workspace = self
                    .graphql(
                        "query { issueLabels(first: 250, filter: { team: { null: true } }) \
                         { nodes { id name } } }",
                        json!({}),
                        cancel,
                    )
                    .await?;
                let known: Vec<&Value> = team
                    .pointer("/labels/nodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .chain(
                        workspace
                            .pointer("/issueLabels/nodes")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten(),
                    )
                    .collect();
                for wanted in &issue.labels {
                    let id = known
                        .iter()
                        .find(|label| {
                            text(label, "/name")
                                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
                        })
                        .and_then(|label| owned(label, "/id"))
                        .ok_or_else(|| {
                            IssueError::Invalid(format!(
                                "Linear team {} has no label {wanted:?}",
                                self.team
                            ))
                        })?;
                    label_ids.push(id);
                }
            }
            let mut input = json!({ "teamId": team_id, "title": issue.title });
            if !issue.body.is_empty() {
                input["description"] = json!(issue.body);
            }
            if !label_ids.is_empty() {
                input["labelIds"] = json!(label_ids);
            }
            if let Some(who) = issue.assignees.first() {
                input["assigneeId"] = json!(self.user_id(who, cancel).await?);
            }
            let data = self
                .graphql(
                    &format!(
                        "mutation Create($input: IssueCreateInput!) {{ issueCreate(input: \
                         $input) {{ success issue {{ {SUMMARY_FIELDS} }} }} }}"
                    ),
                    json!({ "input": input }),
                    cancel,
                )
                .await?;
            let created = data
                .pointer("/issueCreate/issue")
                .ok_or_else(|| IssueError::Failed("Linear did not file the issue".to_owned()))?;
            summary(created)
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_agents::secrets::MemorySecretStore;

    use super::*;
    use crate::http::mock::{Mock, Seen};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const KEY: &str = "lin_api_secret";

    fn tracker(mock: &Mock) -> Result<LinearTracker, Box<dyn std::error::Error>> {
        let secrets = Arc::new(MemorySecretStore::new());
        secrets.put(
            "issues/linear",
            &TrackerCredential {
                username: String::new(),
                token: KEY.to_owned(),
            }
            .to_secret()?,
        )?;
        Ok(LinearTracker::new(secrets, None, "ENG").with_endpoint(&mock.url))
    }

    fn node(identifier: &str, state: (&str, &str, &str)) -> Value {
        json!({
            "id": format!("uuid-{identifier}"),
            "identifier": identifier,
            "title": "Crash on launch",
            "url": format!("https://linear.app/acme/issue/{identifier}"),
            "updatedAt": "2026-12-01T10:00:00.000Z",
            "state": { "id": state.0, "name": state.1, "type": state.2 },
            "assignee": { "displayName": "alice" },
            "labels": { "nodes": [{ "name": "Bug" }] },
        })
    }

    fn team_states() -> Value {
        json!({ "states": { "nodes": [
            { "id": "s-done", "name": "Done", "type": "completed", "position": 3.0 },
            { "id": "s-todo", "name": "Todo", "type": "unstarted", "position": 1.0 },
            { "id": "s-prog", "name": "In Progress", "type": "started", "position": 2.0 },
        ] } })
    }

    fn data(value: Value) -> (u16, String) {
        (200, json!({ "data": value }).to_string())
    }

    fn query_of(seen: &Seen) -> String {
        seen.json()["query"].as_str().unwrap_or_default().to_owned()
    }

    #[test]
    fn filters_become_graphql() {
        let filter = IssueFilter {
            assignee: Some("@me".to_owned()),
            labels: vec!["bug".to_owned()],
            query: "crash".to_owned(),
            ..IssueFilter::default()
        };
        assert_eq!(
            issue_filter("ENG", &filter),
            json!({ "and": [
                { "team": { "key": { "eq": "ENG" } } },
                { "state": { "type": { "in": ["triage", "backlog", "unstarted", "started"] } } },
                { "assignee": { "isMe": { "eq": true } } },
                { "labels": { "some": { "name": { "eqIgnoreCase": "bug" } } } },
                { "title": { "containsIgnoreCase": "crash" } },
            ] })
        );
        let all = IssueFilter {
            state: IssueStateFilter::All,
            ..IssueFilter::default()
        };
        assert_eq!(
            issue_filter("ENG", &all),
            json!({ "and": [{ "team": { "key": { "eq": "ENG" } } }] })
        );
    }

    #[test]
    fn state_types_map_to_categories() {
        for (state_type, want) in [
            ("triage", IssueStateCategory::Open),
            ("backlog", IssueStateCategory::Open),
            ("unstarted", IssueStateCategory::Open),
            ("started", IssueStateCategory::Started),
            ("completed", IssueStateCategory::Done),
            ("canceled", IssueStateCategory::Cancelled),
        ] {
            assert_eq!(category(state_type), want, "{state_type}");
        }
    }

    #[tokio::test]
    async fn list_sends_the_key_and_the_filter() -> TestResult {
        let mock = Mock::start(|_| {
            data(json!({ "issues": { "nodes": [node("ENG-1", ("s-todo", "Todo", "unstarted"))] } }))
        })
        .await?;
        let issues = tracker(&mock)?
            .list(&IssueFilter::default(), &CancellationToken::new())
            .await?;
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].key, "ENG-1");
        assert_eq!(issues[0].display_key(), "ENG-1");
        assert_eq!(issues[0].labels, vec!["Bug"]);
        assert_eq!(issues[0].assignees, vec!["alice"]);
        let seen = mock.seen();
        assert_eq!(seen[0].authorization.as_deref(), Some(KEY));
        assert_eq!(
            (seen[0].method.as_str(), seen[0].target.as_str()),
            ("POST", "/")
        );
        assert_eq!(seen[0].json()["variables"]["first"], json!(50));
        assert_eq!(
            seen[0].json()["variables"]["filter"]["and"][0],
            json!({ "team": { "key": { "eq": "ENG" } } })
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_comments_oldest_first() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-2", ("s-prog", "In Progress", "started"));
            issue["description"] = json!("It crashes.");
            issue["creator"] = json!({ "displayName": "bob" });
            issue["comments"] = json!({ "nodes": [
                { "body": "second", "createdAt": "2026-12-02T00:00:00Z", "user": { "displayName": "b" } },
                { "body": "first", "createdAt": "2026-12-01T00:00:00Z", "user": null },
            ] });
            data(json!({ "issue": issue }))
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-2", &CancellationToken::new())
            .await?;
        assert_eq!(issue.summary.state.category, IssueStateCategory::Started);
        assert_eq!(issue.body, "It crashes.");
        let bodies: Vec<_> = issue.comments.iter().map(|c| c.body.as_str()).collect();
        assert_eq!(bodies, ["first", "second"]);
        assert_eq!(mock.seen()[0].json()["variables"]["id"], json!("ENG-2"));
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_issue_is_not_found() -> TestResult {
        let mock = Mock::start(|_| {
            (
                200,
                json!({ "errors": [{ "message": "Entity not found: Issue" }], "data": null })
                    .to_string(),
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
    async fn transitions_are_the_teams_other_states_in_order() -> TestResult {
        let mock = Mock::start(|_| {
            data(json!({ "issue": { "state": { "id": "s-todo" }, "team": team_states() } }))
        })
        .await?;
        let moves = tracker(&mock)?
            .transitions("ENG-1", &CancellationToken::new())
            .await?;
        let names: Vec<_> = moves
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str()))
            .collect();
        assert_eq!(names, [("s-prog", "In Progress"), ("s-done", "Done")]);
        assert_eq!(moves[1].to.category, IssueStateCategory::Done);
        Ok(())
    }

    #[tokio::test]
    async fn transition_moves_to_a_listed_state_only() -> TestResult {
        let mock = Mock::start(|seen| {
            if query_of(seen).contains("issueUpdate") {
                data(json!({ "issueUpdate": { "success": true,
                    "issue": node("ENG-1", ("s-done", "Done", "completed")) } }))
            } else {
                data(json!({ "issue": { "id": "uuid-ENG-1",
                    "state": { "id": "s-todo", "name": "Todo" }, "team": team_states() } }))
            }
        })
        .await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        let moved = tracker.transition("ENG-1", "s-done", &cancel).await?;
        assert_eq!(moved.state.category, IssueStateCategory::Done);
        let update = &mock.seen()[1];
        assert_eq!(
            update.json()["variables"],
            json!({ "id": "uuid-ENG-1", "input": { "stateId": "s-done" } })
        );
        assert!(matches!(
            tracker.transition("ENG-1", "s-todo", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert_eq!(mock.seen().len(), 3, "a refused move sends no update");
        Ok(())
    }

    #[tokio::test]
    async fn comment_goes_to_the_issues_id() -> TestResult {
        let mock = Mock::start(|seen| {
            if query_of(seen).contains("commentCreate") {
                data(json!({ "commentCreate": { "success": true, "comment": {
                    "body": "On it", "createdAt": "2026-12-03T00:00:00Z",
                    "user": { "displayName": "me" } } } }))
            } else {
                data(json!({ "issue": { "id": "uuid-ENG-1" } }))
            }
        })
        .await?;
        let made = tracker(&mock)?
            .comment("ENG-1", "  On it ", &CancellationToken::new())
            .await?;
        assert_eq!(made.author.as_deref(), Some("me"));
        assert_eq!(
            mock.seen()[1].json()["variables"]["input"],
            json!({ "issueId": "uuid-ENG-1", "body": "On it" })
        );
        Ok(())
    }

    #[tokio::test]
    async fn create_resolves_labels_and_the_assignee() -> TestResult {
        let mock = Mock::start(|seen| {
            let query = query_of(seen);
            if query.contains("teams(filter") {
                data(json!({ "teams": { "nodes": [{ "id": "team-1",
                    "labels": { "nodes": [{ "id": "l-bug", "name": "Bug" }] } }] } }))
            } else if query.contains("issueLabels") {
                data(json!({ "issueLabels": { "nodes": [{ "id": "l-ui", "name": "UI" }] } }))
            } else if query.contains("viewer") {
                data(json!({ "viewer": { "id": "user-me" } }))
            } else {
                data(json!({ "issueCreate": { "success": true,
                    "issue": node("ENG-9", ("s-todo", "Todo", "unstarted")) } }))
            }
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
        let create = seen.last().ok_or("no create")?;
        assert_eq!(
            create.json()["variables"]["input"],
            json!({ "teamId": "team-1", "title": "Crash", "description": "Steps",
                    "labelIds": ["l-bug", "l-ui"], "assigneeId": "user-me" })
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_label_files_nothing() -> TestResult {
        let mock = Mock::start(|seen| {
            if query_of(seen).contains("teams(filter") {
                data(json!({ "teams": { "nodes": [{ "id": "team-1",
                    "labels": { "nodes": [] } }] } }))
            } else {
                data(json!({ "issueLabels": { "nodes": [] } }))
            }
        })
        .await?;
        let err = tracker(&mock)?
            .create(
                &NewIssue {
                    title: "x".to_owned(),
                    labels: vec!["nope".to_owned()],
                    ..NewIssue::default()
                },
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(_))));
        assert!(
            !mock
                .seen()
                .iter()
                .any(|s| query_of(s).contains("issueCreate"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn no_key_or_a_refused_key_is_unavailable() -> TestResult {
        let mock = Mock::start(|_| (401, "{}".to_owned())).await?;
        let none = LinearTracker::new(Arc::new(MemorySecretStore::new()), None, "ENG")
            .with_endpoint(&mock.url);
        let cancel = CancellationToken::new();
        assert!(matches!(
            none.list(&IssueFilter::default(), &cancel).await,
            Err(IssueError::Unavailable(why)) if why.contains("add an API key")
        ));
        assert!(mock.seen().is_empty(), "nothing is sent without a key");
        assert!(matches!(
            tracker(&mock)?.list(&IssueFilter::default(), &cancel).await,
            Err(IssueError::Unavailable(why)) if why.contains("refused")
        ));
        Ok(())
    }

    #[tokio::test]
    async fn teams_are_listed_by_name() -> TestResult {
        let mock = Mock::start(|_| {
            data(json!({ "teams": { "nodes": [
                { "id": "2", "key": "OPS", "name": "Operations" },
                { "id": "1", "key": "ENG", "name": "engineering" },
            ] } }))
        })
        .await?;
        let teams = tracker(&mock)?.teams(&CancellationToken::new()).await?;
        let keys: Vec<_> = teams.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["ENG", "OPS"]);
        Ok(())
    }
}
