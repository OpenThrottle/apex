//! Linear through its GraphQL API, signed in with a personal API key from the secret store.
//!
//! A tracker is bound to one team (its key, `ENG`): listings are that team's issues, new issues
//! are filed there, and transitions are that team's workflow states.

use std::sync::Arc;

use ot_agents::secrets::SecretStore;
use ot_store::domain::{
    Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts,
    IssueCycle, IssueEstimate, IssueFilter, IssueLabel, IssueParent, IssuePermissions,
    IssuePriority, IssuePriorityRank, IssueSort, IssueState, IssueStateCategory, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, IssueUser, LinearTeam, NewIssue, RepositoryId,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::credentials::{self, TrackerCredential};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, checked_assignees, checked_labels,
    checked_new_issue, comment_body, http, rfc3339,
};

/// Linear's GraphQL endpoint.
pub const LINEAR_API_URL: &str = "https://api.linear.app/graphql";

/// The fields every listed issue is read with.
const SUMMARY_FIELDS: &str = "id identifier title url updatedAt createdAt \
     creator { id displayName name avatarUrl } \
     state { id name type } assignee { id displayName name avatarUrl } \
     labels(first: 50) { nodes { name color description } } \
     priority priorityLabel project { name } cycle { name number endsAt } estimate \
     parent { identifier title url }";

/// What an opened issue is read with on top of [`SUMMARY_FIELDS`]: the branch Linear suggests and
/// the history (state, label and assignee changes, and the few others [`describe_other`] words).
const DETAIL_FIELDS: &str = "description branchName \
     history(first: 100) { nodes { createdAt actor { displayName name } \
     fromState { name } toState { name } addedLabels { name } removedLabels { name } \
     fromAssignee { displayName name } toAssignee { displayName name } \
     fromPriority toPriority fromTitle toTitle fromEstimate toEstimate \
     fromCycle { name number } toCycle { name number } \
     fromProject { name } toProject { name } fromParent { identifier } toParent { identifier } \
     updatedDescription relationChanges { identifier type } attachment { title } \
     archived trashed } }";

/// Issues read to sort a listing by priority, which Linear's `orderBy` cannot do.
const PRIORITY_SORT_WINDOW: usize = 300;

/// The most issues a count reads before it stops and reports "this many or more".
const COUNT_CAP: usize = 1000;

/// Nodes per page of a count (ids only, so Linear's largest page is cheap).
const COUNT_PAGE: u32 = 250;

/// The message a rate-limited request fails with, so a count can tell it from other failures.
const RATE_LIMITED: &str = "Linear is rate limiting requests: try again shortly";

/// Nodes per page of a label, member or issue listing (Linear's largest page is 250).
const PAGE: u32 = 100;

/// What the Linear adapter can do beyond reading, commenting, moving and filing: the pickers,
/// priority, and the read-only extras (project, cycle, estimate, parent, history, counts).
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
    priority: true,
    set_priority: true,
    project: true,
    cycle: true,
    estimate: true,
    parent: true,
    activity: true,
    counts: true,
};

/// Linear does not report what the viewer may do: its pickers are offered and a refusal surfaces
/// as the error the tracker gives (OT plan 389a511d, decision b).
const PERMISSIONS: IssuePermissions = IssuePermissions {
    can_update: false,
    can_delete: false,
    can_minimize: false,
    can_pin: false,
    can_set_labels: true,
    can_set_assignees: true,
};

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
    if let Some(rank) = filter.priority {
        and.push(json!({ "priority": { "eq": priority_number(rank) } }));
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        and.push(json!({ "title": { "containsIgnoreCase": query } }));
    }
    json!({ "and": and })
}

/// Linear's number for a rank: 0 none, 1 urgent, 2 high, 3 medium, 4 low.
const fn priority_number(rank: IssuePriorityRank) -> u8 {
    match rank {
        IssuePriorityRank::None => 0,
        IssuePriorityRank::Urgent => 1,
        IssuePriorityRank::High => 2,
        IssuePriorityRank::Medium => 3,
        IssuePriorityRank::Low => 4,
    }
}

/// The rank of Linear's priority number; anything unknown ranks as none.
const fn priority_rank(number: i64) -> IssuePriorityRank {
    match number {
        1 => IssuePriorityRank::Urgent,
        2 => IssuePriorityRank::High,
        3 => IssuePriorityRank::Medium,
        4 => IssuePriorityRank::Low,
        _ => IssuePriorityRank::None,
    }
}

/// Linear's fixed priorities, most urgent first and "No priority" last (Linear's API lists no
/// others).
fn priorities() -> Vec<IssuePriority> {
    [
        (1_u8, "Urgent"),
        (2, "High"),
        (3, "Medium"),
        (4, "Low"),
        (0, "No priority"),
    ]
    .into_iter()
    .map(|(number, name)| IssuePriority {
        id: number.to_string(),
        name: name.to_owned(),
        rank: priority_rank(i64::from(number)),
    })
    .collect()
}

/// The priority an issue node carries; none for "No priority" (0) or a node without the field.
fn priority_of(node: &Value) -> Option<IssuePriority> {
    // Linear sends the number as a float (`2.0`).
    let number = node.get("priority").and_then(Value::as_f64)?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Linear's priority is 0 to 4; anything else ranks as none"
    )]
    let number = number as i64;
    let rank = priority_rank(number);
    if rank == IssuePriorityRank::None {
        return None;
    }
    let fallback = priorities()
        .into_iter()
        .find(|priority| priority.rank == rank)
        .map(|priority| priority.name)
        .unwrap_or_default();
    Some(IssuePriority {
        id: number.to_string(),
        name: owned(node, "/priorityLabel")
            .filter(|label| !label.is_empty())
            .unwrap_or(fallback),
        rank,
    })
}

/// The cycle an issue node is planned in, named "Cycle 12" when it has no name of its own.
fn cycle_of(node: &Value) -> Option<IssueCycle> {
    let cycle = node.get("cycle").filter(|cycle| !cycle.is_null())?;
    let name = owned(cycle, "/name")
        .filter(|name| !name.is_empty())
        .or_else(|| {
            cycle
                .get("number")
                .and_then(Value::as_f64)
                .map(|number| format!("Cycle {number}"))
        })?;
    Some(IssueCycle {
        name,
        ends_at: owned(cycle, "/endsAt"),
    })
}

fn parent_of(node: &Value) -> Option<IssueParent> {
    let parent = node.get("parent").filter(|parent| !parent.is_null())?;
    Some(IssueParent {
        key: owned(parent, "/identifier")?,
        title: owned(parent, "/title").unwrap_or_default(),
        url: owned(parent, "/url").unwrap_or_default(),
    })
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
        reason: None,
    }
}

/// A Linear user node: the id Linear assigns by, the display name as the login, the full name.
fn user(node: &Value) -> Option<IssueUser> {
    let login = owned(node, "/displayName").or_else(|| owned(node, "/name"))?;
    Some(IssueUser {
        id: owned(node, "/id").unwrap_or_else(|| login.clone()),
        name: owned(node, "/name").filter(|name| !name.is_empty() && *name != login),
        avatar_url: owned(node, "/avatarUrl").filter(|url| !url.is_empty()),
        login,
    })
}

/// A Linear label node: its name, colour (`#rrggbb`) and description.
fn label(node: &Value) -> Option<IssueLabel> {
    Some(IssueLabel {
        name: owned(node, "/name")?,
        color: owned(node, "/color").filter(|color| !color.is_empty()),
        description: owned(node, "/description").filter(|text| !text.is_empty()),
    })
}

/// Whether `who` is a Linear id (a UUID) rather than a name to look up.
fn is_id(who: &str) -> bool {
    who.len() == 36
        && who.matches('-').count() == 4
        && who.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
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
        assignees: node.get("assignee").and_then(user).into_iter().collect(),
        labels: node
            .pointer("/labels/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(label)
            .collect(),
        url: owned(node, "/url").unwrap_or_default(),
        updated_at: owned(node, "/updatedAt"),
        created_at: owned(node, "/createdAt"),
        opened_by: node.get("creator").and_then(user),
        priority: priority_of(node),
        project: owned(node, "/project/name").filter(|name| !name.is_empty()),
        cycle: cycle_of(node),
        estimate: node
            .get("estimate")
            .and_then(Value::as_f64)
            .map(|value| IssueEstimate {
                value,
                unit: Some("points".to_owned()),
            }),
        parent: parent_of(node),
    })
}

fn comment(node: &Value) -> IssueComment {
    IssueComment {
        author: owned(node, "/user/displayName"),
        body: owned(node, "/body").unwrap_or_default(),
        created_at: owned(node, "/createdAt"),
        ..IssueComment::default()
    }
}

/// Who made a history change: the display name, else the name.
fn actor_of(node: &Value) -> Option<String> {
    owned(node, "/actor/displayName")
        .or_else(|| owned(node, "/actor/name"))
        .filter(|name| !name.is_empty())
}

/// The name of a user node of a history entry.
fn person(node: &Value) -> Option<String> {
    user(node).map(|user| user.login)
}

/// The names in a history entry's label list.
fn names(node: &Value, pointer: &str) -> Vec<String> {
    node.pointer(pointer)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| owned(label, "/name"))
        .collect()
}

/// A change `describe_other` words, or none when the entry did not carry one.
fn describe_other(node: &Value) -> Vec<String> {
    let set = |pointer: &str| node.pointer(pointer).filter(|value| !value.is_null());
    let mut out = Vec::new();
    if set("/toPriority").is_some() || set("/fromPriority").is_some() {
        let name = |pointer: &str| {
            let number = node.pointer(pointer).and_then(Value::as_f64).unwrap_or(0.0);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "Linear's priority is 0 to 4"
            )]
            let number = number as i64;
            priorities()
                .into_iter()
                .find(|priority| priority.id == number.to_string())
                .map_or_else(|| "No priority".to_owned(), |priority| priority.name)
        };
        out.push(format!(
            "Priority changed from {} to {}",
            name("/fromPriority"),
            name("/toPriority")
        ));
    }
    if let Some(to) = owned(node, "/toTitle") {
        out.push(format!("Renamed to {to}"));
    }
    if set("/toEstimate").is_some() || set("/fromEstimate").is_some() {
        let show = |pointer: &str| {
            node.pointer(pointer)
                .and_then(Value::as_f64)
                .map_or_else(|| "none".to_owned(), |value| value.to_string())
        };
        out.push(format!(
            "Estimate changed from {} to {}",
            show("/fromEstimate"),
            show("/toEstimate")
        ));
    }
    for (kind, pointer) in [
        ("Cycle", "/name"),
        ("Project", "/name"),
        ("Parent", "/identifier"),
    ] {
        let lower = kind.to_lowercase();
        let side = |which: &str| owned(node, &format!("/{which}{kind}{pointer}"));
        let (from, to) = (side("from"), side("to"));
        let text = match (from, to) {
            (Some(from), Some(to)) => format!("{kind} changed from {from} to {to}"),
            (None, Some(to)) => format!("Added to {lower} {to}"),
            (Some(from), None) => format!("Removed from {lower} {from}"),
            (None, None) => continue,
        };
        out.push(text);
    }
    if node.get("updatedDescription").and_then(Value::as_bool) == Some(true) {
        out.push("Edited the description".to_owned());
    }
    for change in node
        .get("relationChanges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(other), Some(code)) = (owned(change, "/identifier"), owned(change, "/type")) {
            out.push(describe_relation(&code, &other));
        }
    }
    if let Some(title) = owned(node, "/attachment/title") {
        out.push(format!("Attached {title}"));
    }
    if node.get("archived").and_then(Value::as_bool) == Some(true) {
        out.push("Archived".to_owned());
    }
    if node.get("trashed").and_then(Value::as_bool) == Some(true) {
        out.push("Moved to the trash".to_owned());
    }
    out
}

/// A relation change in words, from Linear's two-letter code (`IssueRelationHistoryPayload.type`).
fn describe_relation(code: &str, other: &str) -> String {
    match code {
        "ab" => format!("Marked as blocked by {other}"),
        "rb" => format!("No longer blocked by {other}"),
        "ax" => format!("Marked as blocking {other}"),
        "rx" => format!("No longer blocking {other}"),
        "ar" => format!("Related to {other}"),
        "rr" => format!("No longer related to {other}"),
        "ad" => format!("Marked as a duplicate of {other}"),
        "rd" => format!("No longer a duplicate of {other}"),
        "am" => format!("{other} marked as a duplicate of this issue"),
        "rm" => format!("{other} no longer a duplicate of this issue"),
        "br" => format!("Blocker {other} resolved"),
        "bo" => format!("Blocker {other} reopened"),
        _ => format!("Relation with {other} changed"),
    }
}

/// One history node as the changes it made, in the order state, labels, assignee, others. A node
/// of a kind this adapter does not know becomes one [`IssueChange::Other`], never an error.
fn activity_of(node: &Value) -> Vec<IssueActivity> {
    let (actor, at) = (actor_of(node), owned(node, "/createdAt"));
    let mut changes = Vec::new();
    if let Some(to) = owned(node, "/toState/name") {
        changes.push(IssueChange::StateChanged {
            from: owned(node, "/fromState/name"),
            to,
        });
    }
    changes.extend(
        names(node, "/addedLabels")
            .into_iter()
            .map(|label| IssueChange::LabelAdded { label }),
    );
    changes.extend(
        names(node, "/removedLabels")
            .into_iter()
            .map(|label| IssueChange::LabelRemoved { label }),
    );
    if let Some(assignee) = node.get("toAssignee").and_then(person) {
        changes.push(IssueChange::AssigneeAdded { assignee });
    }
    if let Some(assignee) = node.get("fromAssignee").and_then(person) {
        changes.push(IssueChange::AssigneeRemoved { assignee });
    }
    changes.extend(
        describe_other(node)
            .into_iter()
            .map(|text| IssueChange::Other { text }),
    );
    if changes.is_empty() {
        changes.push(IssueChange::Other {
            text: "Updated the issue".to_owned(),
        });
    }
    changes
        .into_iter()
        .map(|change| IssueActivity {
            actor: actor.clone(),
            at: at.clone(),
            change,
        })
        .collect()
}

/// An issue's history, oldest first, opened by the issue's creation (history has no entry for it).
fn history(node: &Value) -> Vec<IssueActivity> {
    let mut entries: Vec<IssueActivity> = node
        .pointer("/history/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(activity_of)
        .collect();
    // RFC 3339 timestamps in one zone sort as text; the sort is stable, so the changes of one
    // entry keep their order.
    entries.sort_by(|a, b| a.at.cmp(&b.at));
    // A burst of edits ("Edited the description" five times in a minute) reads as one.
    entries.dedup_by(|later, earlier| {
        later.actor == earlier.actor
            && later.change == earlier.change
            && matches!(later.change, IssueChange::Other { .. })
    });
    if let Some(at) = owned(node, "/createdAt") {
        entries.insert(
            0,
            IssueActivity {
                actor: owned(node, "/creator/displayName"),
                at: Some(at),
                change: IssueChange::Opened,
            },
        );
    }
    entries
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
        body: owned(node, "/description").unwrap_or_default(),
        author: owned(node, "/creator/displayName"),
        comments,
        branch_name: owned(node, "/branchName").filter(|name| !name.is_empty()),
        activity: history(node),
        ..Issue::new(summary(node)?)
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

    async fn credential(&self) -> Result<TrackerCredential, IssueError> {
        let repository = self.repository;
        ot_agents::secrets::blocking(&self.secrets, move |store| {
            credentials::read(store, IssueTrackerKind::Linear, "", repository)
        })
        .await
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
        let credential = self.credential().await?;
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
                    "query Team($key: String!) {{ teams(first: 1, filter: {{ key: {{ eq: $key }} }}) \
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

    /// The id of the user an assignee names: an id as is, `@me` the signed-in user, anything else a
    /// display name, name or email to look up.
    async fn user_id(&self, who: &str, cancel: &CancellationToken) -> Result<String, IssueError> {
        if is_id(who) {
            return Ok(who.to_owned());
        }
        let (query, variables, pointer) = if who == "@me" {
            (
                "query { viewer { id } }".to_owned(),
                json!({}),
                "/viewer/id",
            )
        } else {
            (
                "query User($who: String!) { users(first: 1, filter: { or: [\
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

    /// Every page of the connection at `pointer` in the answer to `query`, which takes `$after`
    /// (and whatever else `variables` holds). Stops at the last page.
    async fn paged(
        &self,
        query: &str,
        variables: Value,
        pointer: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, IssueError> {
        self.paged_up_to(query, variables, pointer, usize::MAX, cancel)
            .await
            .map(|(nodes, _)| nodes)
    }

    /// [`Self::paged`], stopping once `max` nodes are read: the nodes (at most `max`) and whether
    /// the connection held more.
    async fn paged_up_to(
        &self,
        query: &str,
        variables: Value,
        pointer: &str,
        max: usize,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Value>, bool), IssueError> {
        let mut nodes = Vec::new();
        let mut after = Value::Null;
        loop {
            let mut vars = variables.clone();
            vars["after"] = after;
            let data = self.graphql(query, vars, cancel).await?;
            let connection = data.pointer(pointer).ok_or_else(|| {
                IssueError::Unavailable(format!(
                    "Linear has no team {} that this API key can see: choose another in Issues \
                     settings",
                    self.team
                ))
            })?;
            nodes.extend(
                connection
                    .get("nodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            let more = connection
                .pointer("/pageInfo/hasNextPage")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let cursor = text(connection, "/pageInfo/endCursor");
            if nodes.len() >= max {
                let beyond = nodes.len() > max || (more && cursor.is_some());
                nodes.truncate(max);
                return Ok((nodes, beyond));
            }
            match cursor {
                Some(cursor) if more => after = json!(cursor),
                _ => return Ok((nodes, false)),
            }
        }
    }

    /// The labels an issue of the team can carry, each with Linear's id: the team's own and the
    /// workspace's, to the last page.
    async fn label_nodes(&self, cancel: &CancellationToken) -> Result<Vec<Value>, IssueError> {
        self.paged(
            &format!(
                "query Labels($team: String!, $after: String) {{ issueLabels(first: {PAGE}, \
                 after: $after, filter: {{ or: [{{ team: {{ key: {{ eq: $team }} }} }}, \
                 {{ team: {{ null: true }} }}] }}) {{ nodes {{ id name color description }} \
                 pageInfo {{ hasNextPage endCursor }} }} }}"
            ),
            json!({ "team": self.team }),
            "/issueLabels",
            cancel,
        )
        .await
    }

    /// The ids of the labels named `names` (ignoring case), or [`IssueError::Invalid`] naming
    /// the first the team has none of.
    async fn label_ids(
        &self,
        names: &[String],
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, IssueError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let known = self.label_nodes(cancel).await?;
        let mut ids: Vec<String> = Vec::new();
        for wanted in names {
            let id = known
                .iter()
                .find(|label| {
                    text(label, "/name").is_some_and(|name| name.eq_ignore_ascii_case(wanted))
                })
                .and_then(|label| owned(label, "/id"))
                .ok_or_else(|| {
                    IssueError::Invalid(format!(
                        "Linear team {} has no label {wanted:?}",
                        self.team
                    ))
                })?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// How many issues `filter` admits, reading ids only, to [`COUNT_CAP`].
    async fn count(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<IssueCount, IssueError> {
        let (nodes, more) = self
            .paged_up_to(
                &format!(
                    "query Count($filter: IssueFilter, $after: String) {{ issues(filter: \
                     $filter, first: {COUNT_PAGE}, after: $after) {{ nodes {{ id }} \
                     pageInfo {{ hasNextPage endCursor }} }} }}"
                ),
                json!({ "filter": issue_filter(&self.team, filter) }),
                "/issues",
                COUNT_CAP,
                cancel,
            )
            .await?;
        Ok(IssueCount {
            count: nodes.len() as u64,
            at_least: more,
        })
    }

    /// `issueUpdate` on issue `key` with `input`, then the issue as it reads afterwards.
    async fn update(
        &self,
        key: &str,
        input: Value,
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let node = self.issue_node(key, "id", cancel).await?;
        let id = owned(&node, "/id").ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
        let data = self
            .graphql(
                "mutation Update($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, \
                 input: $input) { success } }",
                json!({ "id": id, "input": input }),
                cancel,
            )
            .await?;
        if data
            .pointer("/issueUpdate/success")
            .and_then(Value::as_bool)
            == Some(false)
        {
            return Err(IssueError::Failed(format!("Linear did not update {key}")));
        }
        self.get(key, cancel).await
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
    if status == StatusCode::TOO_MANY_REQUESTS
        || text(&body, "/errors/0/extensions/code") == Some("RATELIMITED")
    {
        return Err(IssueError::Failed(RATE_LIMITED.to_owned()));
    }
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
            let order = match filter.sort {
                IssueSort::Created => "createdAt",
                // Linear's `orderBy` has only updatedAt and createdAt, so a priority sort reads a
                // window of the most recently updated issues and orders it here (urgent first,
                // unprioritised last, ties keep their most-recently-updated order).
                IssueSort::Updated | IssueSort::Priority => "updatedAt",
            };
            let by_priority = filter.sort == IssueSort::Priority;
            let want = if by_priority {
                PRIORITY_SORT_WINDOW
            } else {
                filter.capped_limit()
            };
            let (nodes, _) = self
                .paged_up_to(
                    &format!(
                        "query Issues($filter: IssueFilter, $after: String) {{ issues(filter: \
                         $filter, first: {PAGE}, after: $after, orderBy: {order}) {{ nodes {{ \
                         {SUMMARY_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }}"
                    ),
                    json!({ "filter": issue_filter(&self.team, filter) }),
                    "/issues",
                    want,
                    cancel,
                )
                .await?;
            let mut issues = nodes.iter().map(summary).collect::<Result<Vec<_>, _>>()?;
            if by_priority {
                issues.sort_by_key(|issue| {
                    issue
                        .priority
                        .as_ref()
                        .map_or(IssuePriorityRank::None, |priority| priority.rank)
                });
            }
            issues.truncate(filter.capped_limit());
            Ok(issues)
        })
    }

    fn changed_since<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(async move {
            let mut filter = issue_filter(&self.team, &IssueFilter::default());
            filter["updatedAt"] = json!({ "gte": rfc3339(since)? });
            let nodes = self
                .paged(
                    &format!(
                        "query Changed($filter: IssueFilter, $after: String) {{ issues(filter: \
                         $filter, first: {PAGE}, after: $after, orderBy: createdAt) {{ nodes {{ \
                         {SUMMARY_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }}"
                    ),
                    json!({ "filter": filter }),
                    "/issues",
                    cancel,
                )
                .await?;
            let issues = nodes.iter().map(summary).collect::<Result<Vec<_>, _>>()?;
            Ok(ChangedIssues::new(issues))
        })
    }

    fn signed_in_user<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(async move {
            let data = self
                .graphql(
                    "query { viewer { id displayName name avatarUrl } }",
                    json!({}),
                    cancel,
                )
                .await?;
            data.get("viewer")
                .and_then(user)
                .ok_or_else(|| IssueError::Failed("Linear did not say who is signed in".to_owned()))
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
                        "{SUMMARY_FIELDS} {DETAIL_FIELDS} \
                         comments(first: 100) {{ nodes {{ body createdAt user {{ displayName }} \
                         }} }}"
                    ),
                    cancel,
                )
                .await?;
            Ok(Issue {
                capabilities: CAPABILITIES,
                permissions: PERMISSIONS,
                ..issue(&node)?
            })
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
            let mut labels: Vec<IssueLabel> = self
                .label_nodes(cancel)
                .await?
                .iter()
                .filter_map(label)
                .collect();
            labels.sort_by_key(|label| label.name.to_lowercase());
            Ok(labels)
        })
    }

    fn assignable_users<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueUser>, IssueError>> {
        Box::pin(async move {
            let nodes = self
                .paged(
                    &format!(
                        "query Members($team: String!, $after: String) {{ teams(first: 1, filter: \
                         {{ key: {{ eq: $team }} }}) {{ nodes {{ members(first: {PAGE}, after: $after) \
                         {{ nodes {{ id displayName name avatarUrl }} \
                         pageInfo {{ hasNextPage endCursor }} }} }} }} }}"
                    ),
                    json!({ "team": self.team }),
                    "/teams/nodes/0/members",
                    cancel,
                )
                .await?;
            let mut users: Vec<IssueUser> = nodes.iter().filter_map(user).collect();
            users.sort_by_key(|user| user.login.to_lowercase());
            Ok(users)
        })
    }

    fn priorities<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssuePriority>, IssueError>> {
        Box::pin(async move { Ok(priorities()) })
    }

    fn set_priority<'a>(
        &'a self,
        key: &'a str,
        priority_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            // Clearing is Linear's priority 0, "No priority".
            let number = match priority_id.map(str::trim) {
                None | Some("") => 0,
                Some(id) => id
                    .parse::<u8>()
                    .ok()
                    .filter(|number| *number <= 4)
                    .ok_or_else(|| IssueError::Invalid(format!("Linear has no priority {id:?}")))?,
            };
            self.update(key, json!({ "priority": number }), cancel)
                .await
        })
    }

    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(async move {
            let mut counts = IssueCounts::default();
            // Linear has no total on a connection, so Open and Assigned to me are counted by
            // paging ids; Closed and All could be huge, so they stay unanswered.
            let open = IssueFilter::default();
            let assigned = IssueFilter {
                assignee: Some("@me".to_owned()),
                ..IssueFilter::default()
            };
            for (filter, slot) in [(&open, &mut counts.open), (&assigned, &mut counts.assigned)] {
                match self.count(filter, cancel).await {
                    Ok(count) => *slot = Some(count),
                    // Rate limited: answer what is known, never fail the listing over a badge.
                    Err(IssueError::Failed(why)) if why == RATE_LIMITED => break,
                    Err(err) => return Err(err),
                }
            }
            Ok(counts)
        })
    }

    fn set_labels<'a>(
        &'a self,
        key: &'a str,
        labels: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let ids = self.label_ids(&checked_labels(labels), cancel).await?;
            self.update(key, json!({ "labelIds": ids }), cancel).await
        })
    }

    fn set_assignees<'a>(
        &'a self,
        key: &'a str,
        assignees: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let wanted = checked_assignees(assignees, CAPABILITIES, IssueTrackerKind::Linear)?;
            // null clears the assignee.
            let assignee = match wanted.first() {
                Some(who) if who == "@me" => json!(self.user_id(who, cancel).await?),
                Some(id) => json!(id),
                None => Value::Null,
            };
            self.update(key, json!({ "assigneeId": assignee }), cancel)
                .await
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
                    body: body.to_owned(),
                    ..IssueComment::default()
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
            let assignees =
                checked_assignees(&issue.assignees, CAPABILITIES, IssueTrackerKind::Linear)?;
            let label_ids = self.label_ids(&issue.labels, cancel).await?;
            let team = self.team_node("id", cancel).await?;
            let team_id = owned(&team, "/id").ok_or_else(|| {
                IssueError::Failed("Linear returned a team with no id".to_owned())
            })?;
            let mut input = json!({ "teamId": team_id, "title": issue.title });
            if !issue.body.is_empty() {
                input["description"] = json!(issue.body);
            }
            if !label_ids.is_empty() {
                input["labelIds"] = json!(label_ids);
            }
            if let Some(who) = assignees.first() {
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

    #[cfg(unix)]
    #[tokio::test]
    async fn a_key_kept_in_1password_is_sent() -> TestResult {
        let op = ot_agents::testing::FakeOp::printing(KEY)?;
        let secrets = op.store();
        let saved = TrackerCredential {
            username: String::new(),
            token: "op://Work/Linear/key".to_owned(),
        };
        secrets.put("issues/linear", &saved.to_secret()?)?;
        let shown = credentials::saved(secrets.as_ref(), IssueTrackerKind::Linear, "", None)?;
        assert_eq!(shown.map(|login| login.token), Some(saved.token));
        assert!(op.calls().is_empty(), "showing it asks nothing");

        let mock = Mock::start(|_| data(json!({ "issues": { "nodes": [] } }))).await?;
        LinearTracker::new(secrets, None, "ENG")
            .with_endpoint(&mock.url)
            .list(&IssueFilter::default(), &CancellationToken::new())
            .await?;
        assert_eq!(mock.seen()[0].authorization.as_deref(), Some(KEY));
        assert_eq!(op.calls().len(), 1);
        Ok(())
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
        assert_eq!(issues[0].labels, vec![IssueLabel::named("Bug")]);
        assert_eq!(issues[0].assignees, vec![IssueUser::named("alice")]);
        let seen = mock.seen();
        assert_eq!(seen[0].authorization.as_deref(), Some(KEY));
        assert_eq!(
            (seen[0].method.as_str(), seen[0].target.as_str()),
            ("POST", "/")
        );
        assert!(query_of(&seen[0]).contains("first: 100"));
        assert!(query_of(&seen[0]).contains("orderBy: updatedAt"));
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
            if query.contains("issueLabels") {
                data(json!({ "issueLabels": { "nodes": [
                    { "id": "l-bug", "name": "Bug" }, { "id": "l-ui", "name": "UI" }] } }))
            } else if query.contains("teams(first: 1, filter") {
                data(json!({ "teams": { "nodes": [{ "id": "team-1" }] } }))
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
            if query_of(seen).contains("teams(first: 1, filter") {
                data(json!({ "teams": { "nodes": [{ "id": "team-1" }] } }))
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

    fn label_page(nodes: Value, next: Option<&str>) -> (u16, String) {
        data(json!({ "issueLabels": { "nodes": nodes, "pageInfo": {
            "hasNextPage": next.is_some(), "endCursor": next } } }))
    }

    #[tokio::test]
    async fn reads_carry_colours_and_user_ids() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-3", ("s-todo", "Todo", "unstarted"));
            issue["assignee"] = json!({ "id": "u-1", "displayName": "alice", "name": "Alice A",
                "avatarUrl": "https://img/a.png" });
            issue["labels"] = json!({ "nodes": [
                { "name": "Bug", "color": "#eb5757", "description": "Broken" }] });
            data(json!({ "issue": issue }))
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-3", &CancellationToken::new())
            .await?;
        assert_eq!(
            issue.summary.assignees,
            vec![IssueUser {
                id: "u-1".to_owned(),
                login: "alice".to_owned(),
                name: Some("Alice A".to_owned()),
                avatar_url: Some("https://img/a.png".to_owned()),
            }]
        );
        assert_eq!(
            issue.summary.labels,
            vec![IssueLabel {
                name: "Bug".to_owned(),
                color: Some("#eb5757".to_owned()),
                description: Some("Broken".to_owned()),
            }]
        );
        assert!(issue.capabilities.set_labels && issue.capabilities.set_assignees);
        assert!(!issue.capabilities.multiple_assignees && !issue.capabilities.edit_issue);
        // The tracker reports no permissions, so the pickers are offered (decision b).
        assert!(issue.permissions.can_set_labels && issue.permissions.can_set_assignees);
        assert!(!issue.permissions.can_update && !issue.permissions.can_delete);
        let query = query_of(&mock.seen()[0]);
        assert!(query.contains("assignee { id displayName name avatarUrl }"));
        assert!(query.contains("labels(first: 50) { nodes { name color description } }"));
        Ok(())
    }

    #[test]
    fn capabilities_are_the_pickers_priority_and_the_read_only_extras() -> TestResult {
        let tracker = LinearTracker::new(Arc::new(MemorySecretStore::new()), None, "ENG");
        let caps = tracker.capabilities();
        assert!(caps.set_labels && caps.set_assignees && !caps.multiple_assignees);
        assert!(caps.priority && caps.set_priority && caps.project && caps.cycle);
        assert!(caps.estimate && caps.parent && caps.activity && caps.counts);
        assert_eq!(
            IssueCapabilities {
                set_labels: false,
                set_assignees: false,
                priority: false,
                set_priority: false,
                project: false,
                cycle: false,
                estimate: false,
                parent: false,
                activity: false,
                counts: false,
                ..caps
            },
            IssueCapabilities::default()
        );
        Ok(())
    }

    #[tokio::test]
    async fn labels_page_to_the_end_across_team_and_workspace() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.json()["variables"]["after"].is_null() {
                label_page(
                    json!([{ "id": "l-1", "name": "bug", "color": "#f00", "description": "Broken" }]),
                    Some("cur-1"),
                )
            } else {
                label_page(json!([{ "id": "l-2", "name": "Alpha", "color": "#0f0" }]), None)
            }
        })
        .await?;
        let labels = tracker(&mock)?.labels(&CancellationToken::new()).await?;
        let names: Vec<_> = labels.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "bug"]);
        assert_eq!(labels[1].description.as_deref(), Some("Broken"));
        assert_eq!(labels[0].color.as_deref(), Some("#0f0"));
        let seen = mock.seen();
        assert_eq!(seen.len(), 2);
        let query = query_of(&seen[0]);
        assert!(query.contains("issueLabels") && query.contains("team: { null: true }"));
        assert_eq!(seen[0].json()["variables"]["team"], json!("ENG"));
        assert_eq!(seen[1].json()["variables"]["after"], json!("cur-1"));
        Ok(())
    }

    #[tokio::test]
    async fn assignable_users_are_the_teams_members_paged() -> TestResult {
        let mock = Mock::start(|seen| {
            let first = seen.json()["variables"]["after"].is_null();
            let (user, next) = if first {
                (
                    json!({ "id": "u-2", "displayName": "bob", "name": "Bob B",
                    "avatarUrl": "https://img/b.png" }),
                    Some("m-1"),
                )
            } else {
                (
                    json!({ "id": "u-1", "displayName": "alice", "name": "alice" }),
                    None,
                )
            };
            data(
                json!({ "teams": { "nodes": [{ "members": { "nodes": [user], "pageInfo": {
                "hasNextPage": next.is_some(), "endCursor": next } } }] } }),
            )
        })
        .await?;
        let users = tracker(&mock)?
            .assignable_users(&CancellationToken::new())
            .await?;
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].id, "u-1");
        assert_eq!(users[0].name, None, "a name equal to the login is dropped");
        assert_eq!(users[1].name.as_deref(), Some("Bob B"));
        assert_eq!(users[1].avatar_url.as_deref(), Some("https://img/b.png"));
        let seen = mock.seen();
        assert!(query_of(&seen[0]).contains("members(first: 100, after: $after)"));
        assert!(query_of(&seen[0]).contains("teams(first: 1, filter"));
        assert_eq!(seen[0].json()["variables"]["team"], json!("ENG"));
        assert_eq!(seen[1].json()["variables"]["after"], json!("m-1"));
        Ok(())
    }

    /// What Linear scores `query`, as its docs say: 0.1 a property, 1 an object, and a connection multiplies
    /// what is in it by its `first`, or by 50 when it names none
    /// (<https://linear.app/developers/rate-limiting>).
    fn complexity(query: &str) -> f64 {
        /// The score of the selection that starts at `at`, after its `{`, and where it ends.
        fn selection(text: &[u8], mut at: usize) -> (f64, usize) {
            let mut score = 0.0;
            loop {
                while text[at].is_ascii_whitespace() {
                    at += 1;
                }
                if text[at] == b'}' {
                    return (score, at + 1);
                }
                let name = at;
                while text[at].is_ascii_alphanumeric() {
                    at += 1;
                }
                assert!(at > name, "{}", String::from_utf8_lossy(&text[at..]));
                let mut arguments = "";
                if text[at] == b'(' {
                    let open = at;
                    while text[at] != b')' {
                        at += 1;
                    }
                    arguments = std::str::from_utf8(&text[open..at]).expect("text");
                    at += 1;
                }
                while text[at].is_ascii_whitespace() {
                    at += 1;
                }
                if text[at] != b'{' {
                    score += 0.1;
                    continue;
                }
                let inside = at + 1;
                let (children, end) = selection(text, inside);
                let is_connection = text[inside..].trim_ascii_start().starts_with(b"nodes");
                score += if is_connection {
                    let first = arguments.split("first: ").nth(1).map_or(50.0, |rest| {
                        rest.split(|c: char| !c.is_ascii_digit())
                            .next()
                            .and_then(|digits| digits.parse().ok())
                            .expect("a number")
                    });
                    first * children
                } else {
                    1.0 + children
                };
                at = end;
            }
        }
        let open = query.find('{').expect("a selection");
        selection(query.as_bytes(), open + 1).0
    }

    #[test]
    fn the_score_is_the_one_linear_documents() {
        // Its own examples: 66 and 14, rounded up.
        let created = |first: &str| {
            complexity(&format!(
                "query {{ user(id: \"me\") {{ createdIssues{first} {{ nodes {{ id title createdAt }} }} }} }}"
            ))
            .ceil()
        };
        assert!((created("") - 66.0).abs() < 0.01);
        assert!((created("(first: 10)") - 14.0).abs() < 0.01);
        // The people query as it was, refused as too complex: 50 teams by default, 100 members each.
        let old = "query Members { teams(filter: { key: { eq: $team } }) { nodes { members(first: 100) \
                   { nodes { id displayName name avatarUrl } pageInfo { hasNextPage endCursor } } } } }";
        assert!(complexity(old) > 10_000.0, "{}", complexity(old));
    }

    #[tokio::test]
    async fn every_read_stays_under_linears_complexity_limit() -> TestResult {
        let mock = Mock::start(|seen| {
            let query = query_of(seen);
            let page = json!({ "nodes": [], "pageInfo": { "hasNextPage": false } });
            data(if query.contains("members") {
                json!({ "teams": { "nodes": [{ "members": page }] } })
            } else if query.contains("issue(id") {
                json!({ "issue": node("ENG-1", ("s-todo", "Todo", "unstarted")) })
            } else {
                json!({ "issues": page, "issueLabels": page, "teams": { "nodes": [{ "id": "t-1" }] },
                        "users": { "nodes": [{ "id": "u-1" }] } })
            })
        })
        .await?;
        let (linear, cancel) = (tracker(&mock)?, CancellationToken::new());
        linear.assignable_users(&cancel).await?;
        let people = mock.seen();
        let score = complexity(&query_of(&people[0]));
        assert!(score < 500.0, "the people query scores {score}");

        linear.list(&IssueFilter::default(), &cancel).await?;
        linear.changed_since(0, &cancel).await?;
        linear.counts(&cancel).await?;
        linear.labels(&cancel).await?;
        linear.teams(&cancel).await?;
        linear.team_node("id", &cancel).await?;
        linear.user_id("bob", &cancel).await?;
        linear.get("ENG-1", &cancel).await?;
        linear.transitions("ENG-1", &cancel).await?;
        for seen in mock.seen() {
            let query = query_of(&seen);
            let score = complexity(&query);
            assert!(score < 8_000.0, "{score}: {query}");
        }
        Ok(())
    }

    fn update_mock(seen: &Seen) -> (u16, String) {
        let query = query_of(seen);
        if query.contains("issueLabels") {
            label_page(
                json!([{ "id": "l-bug", "name": "Bug" }, { "id": "l-ui", "name": "UI" }]),
                None,
            )
        } else if query.contains("issueUpdate") {
            data(json!({ "issueUpdate": { "success": true } }))
        } else if query.contains("description") {
            data(json!({ "issue": node("ENG-1", ("s-todo", "Todo", "unstarted")) }))
        } else {
            data(json!({ "issue": { "id": "uuid-ENG-1" } }))
        }
    }

    #[tokio::test]
    async fn set_labels_sends_the_whole_set_by_id() -> TestResult {
        let mock = Mock::start(update_mock).await?;
        let issue = tracker(&mock)?
            .set_labels(
                "ENG-1",
                &["ui".to_owned(), " bug ".to_owned(), "UI".to_owned()],
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(issue.summary.key, "ENG-1");
        assert!(issue.capabilities.set_labels);
        let seen = mock.seen();
        let update = seen
            .iter()
            .find(|s| query_of(s).contains("issueUpdate"))
            .ok_or("no update")?;
        assert_eq!(
            update.json()["variables"],
            json!({ "id": "uuid-ENG-1", "input": { "labelIds": ["l-ui", "l-bug"] } })
        );
        assert!(
            query_of(seen.last().ok_or("none")?).contains("description"),
            "read back"
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_labels_can_clear_them() -> TestResult {
        let mock = Mock::start(update_mock).await?;
        tracker(&mock)?
            .set_labels("ENG-1", &[], &CancellationToken::new())
            .await?;
        let seen = mock.seen();
        let update = seen
            .iter()
            .find(|s| query_of(s).contains("issueUpdate"))
            .ok_or("no update")?;
        assert_eq!(
            update.json()["variables"]["input"],
            json!({ "labelIds": [] })
        );
        assert!(!seen.iter().any(|s| query_of(s).contains("issueLabels")));
        Ok(())
    }

    #[tokio::test]
    async fn set_labels_refuses_an_unknown_label_and_sends_no_update() -> TestResult {
        let mock = Mock::start(update_mock).await?;
        let err = tracker(&mock)?
            .set_labels(
                "ENG-1",
                &["Bug".to_owned(), "nope".to_owned()],
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(why)) if why.contains("nope")));
        assert!(
            !mock
                .seen()
                .iter()
                .any(|s| query_of(s).contains("issueUpdate"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_assignees_sets_one_or_clears() -> TestResult {
        let mock = Mock::start(update_mock).await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        tracker
            .set_assignees("ENG-1", &["u-1".to_owned()], &cancel)
            .await?;
        tracker.set_assignees("ENG-1", &[], &cancel).await?;
        let seen = mock.seen();
        let inputs: Vec<Value> = seen
            .iter()
            .filter(|s| query_of(s).contains("issueUpdate"))
            .map(|s| s.json()["variables"]["input"].clone())
            .collect();
        assert_eq!(
            inputs,
            [
                json!({ "assigneeId": "u-1" }),
                json!({ "assigneeId": null })
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_assignees_refuses_more_than_one() -> TestResult {
        let mock = Mock::start(update_mock).await?;
        let err = tracker(&mock)?
            .set_assignees(
                "ENG-1",
                &["u-1".to_owned(), "u-2".to_owned()],
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(err, Err(IssueError::Invalid(_))));
        assert!(mock.seen().is_empty(), "nothing is sent for a refused set");
        Ok(())
    }

    #[test]
    fn ids_are_told_from_names() {
        assert!(is_id("0b8f6c1e-1c2d-4e3f-8a9b-0c1d2e3f4a5b"));
        assert!(!is_id("alice"));
        assert!(!is_id("@me"));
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

    /// An issue node with every new field set, as Linear answers it.
    fn full_node() -> Value {
        let mut issue = node("ENG-7", ("s-prog", "In Progress", "started"));
        issue["priority"] = json!(2.0);
        issue["priorityLabel"] = json!("High");
        issue["project"] = json!({ "name": "Launch" });
        issue["cycle"] =
            json!({ "name": "Sprint A", "number": 12.0, "endsAt": "2026-12-14T00:00:00.000Z" });
        issue["estimate"] = json!(3.0);
        issue["parent"] = json!({ "identifier": "ENG-1", "title": "Epic", "url": "https://linear.app/acme/issue/ENG-1" });
        issue["branchName"] = json!("alice/eng-7-crash");
        issue["description"] = json!("It crashes.");
        issue["createdAt"] = json!("2026-11-01T00:00:00.000Z");
        issue["creator"] = json!({ "displayName": "bob" });
        issue["history"] = json!({ "nodes": [
            { "createdAt": "2026-11-03T00:00:00.000Z", "actor": { "displayName": "alice" },
              "fromState": { "name": "Todo" }, "toState": { "name": "In Progress" } },
            { "createdAt": "2026-11-02T00:00:00.000Z", "actor": { "name": "Bob B" },
              "addedLabels": [{ "name": "Bug" }], "removedLabels": [{ "name": "Triage" }],
              "toAssignee": { "displayName": "alice" } },
            { "createdAt": "2026-11-04T00:00:00.000Z", "actor": null,
              "fromAssignee": { "displayName": "alice" }, "fromPriority": 0.0, "toPriority": 2.0 },
            { "createdAt": "2026-11-05T00:00:00.000Z", "somethingNew": true },
        ] });
        issue
    }

    #[tokio::test]
    async fn an_issue_with_every_field_set() -> TestResult {
        let mock = Mock::start(|_| data(json!({ "issue": full_node() }))).await?;
        let issue = tracker(&mock)?
            .get("ENG-7", &CancellationToken::new())
            .await?;
        let summary = &issue.summary;
        assert_eq!(
            summary.priority,
            Some(IssuePriority {
                id: "2".to_owned(),
                name: "High".to_owned(),
                rank: IssuePriorityRank::High
            })
        );
        assert_eq!(summary.project.as_deref(), Some("Launch"));
        assert_eq!(
            summary.cycle,
            Some(IssueCycle {
                name: "Sprint A".to_owned(),
                ends_at: Some("2026-12-14T00:00:00.000Z".to_owned())
            })
        );
        assert_eq!(
            summary.estimate,
            Some(IssueEstimate {
                value: 3.0,
                unit: Some("points".to_owned())
            })
        );
        assert_eq!(
            summary.parent,
            Some(IssueParent {
                key: "ENG-1".to_owned(),
                title: "Epic".to_owned(),
                url: "https://linear.app/acme/issue/ENG-1".to_owned()
            })
        );
        assert_eq!(issue.branch_name.as_deref(), Some("alice/eng-7-crash"));
        assert!(issue.capabilities.priority && issue.capabilities.counts);
        let changes: Vec<_> = issue
            .activity
            .iter()
            .map(|entry| {
                (
                    entry.actor.as_deref(),
                    entry.at.as_deref(),
                    entry.change.clone(),
                )
            })
            .collect();
        let other = |text: &str| IssueChange::Other {
            text: text.to_owned(),
        };
        assert_eq!(
            changes,
            vec![
                (
                    Some("bob"),
                    Some("2026-11-01T00:00:00.000Z"),
                    IssueChange::Opened
                ),
                (
                    Some("Bob B"),
                    Some("2026-11-02T00:00:00.000Z"),
                    IssueChange::LabelAdded {
                        label: "Bug".to_owned()
                    }
                ),
                (
                    Some("Bob B"),
                    Some("2026-11-02T00:00:00.000Z"),
                    IssueChange::LabelRemoved {
                        label: "Triage".to_owned()
                    }
                ),
                (
                    Some("Bob B"),
                    Some("2026-11-02T00:00:00.000Z"),
                    IssueChange::AssigneeAdded {
                        assignee: "alice".to_owned()
                    }
                ),
                (
                    Some("alice"),
                    Some("2026-11-03T00:00:00.000Z"),
                    IssueChange::StateChanged {
                        from: Some("Todo".to_owned()),
                        to: "In Progress".to_owned()
                    }
                ),
                (
                    None,
                    Some("2026-11-04T00:00:00.000Z"),
                    IssueChange::AssigneeRemoved {
                        assignee: "alice".to_owned()
                    }
                ),
                (
                    None,
                    Some("2026-11-04T00:00:00.000Z"),
                    other("Priority changed from No priority to High")
                ),
                (
                    None,
                    Some("2026-11-05T00:00:00.000Z"),
                    other("Updated the issue")
                ),
            ]
        );
        let query = query_of(&mock.seen()[0]);
        for field in [
            "priorityLabel",
            "project { name }",
            "cycle { name number endsAt }",
            "estimate",
            "parent { identifier title url }",
            "branchName",
            "history(first: 100)",
        ] {
            assert!(query.contains(field), "{field}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_issue_with_no_new_field_set() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-8", ("s-todo", "Todo", "unstarted"));
            issue["priority"] = json!(0.0);
            issue["priorityLabel"] = json!("No priority");
            for field in [
                "project",
                "cycle",
                "estimate",
                "parent",
                "branchName",
                "createdAt",
            ] {
                issue[field] = Value::Null;
            }
            issue["history"] = json!({ "nodes": [] });
            data(json!({ "issue": issue }))
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-8", &CancellationToken::new())
            .await?;
        let summary = &issue.summary;
        assert!(summary.priority.is_none() && summary.project.is_none());
        assert!(summary.cycle.is_none() && summary.estimate.is_none() && summary.parent.is_none());
        assert!(issue.branch_name.is_none() && issue.activity.is_empty());
        Ok(())
    }

    #[test]
    fn an_unnamed_cycle_is_named_by_its_number() {
        let node = json!({ "cycle": { "name": null, "number": 5.0 } });
        assert_eq!(
            cycle_of(&node).map(|cycle| cycle.name),
            Some("Cycle 5".to_owned())
        );
    }

    #[test]
    fn priority_filters_become_graphql() {
        for (rank, number) in [
            (IssuePriorityRank::None, 0),
            (IssuePriorityRank::Urgent, 1),
            (IssuePriorityRank::Low, 4),
        ] {
            let filter = IssueFilter {
                priority: Some(rank),
                state: IssueStateFilter::All,
                ..IssueFilter::default()
            };
            assert_eq!(
                issue_filter("ENG", &filter)["and"][1],
                json!({ "priority": { "eq": number } })
            );
        }
    }

    #[tokio::test]
    async fn sorts_by_created_on_the_server_and_by_priority_here() -> TestResult {
        let mock = Mock::start(|_| {
            let with = |key: &str, priority: f64| {
                let mut issue = node(key, ("s-todo", "Todo", "unstarted"));
                issue["priority"] = json!(priority);
                issue
            };
            data(json!({ "issues": { "nodes": [
                with("ENG-1", 0.0), with("ENG-2", 3.0), with("ENG-3", 1.0), with("ENG-4", 3.0),
            ], "pageInfo": { "hasNextPage": false, "endCursor": null } } }))
        })
        .await?;
        let t = tracker(&mock)?;
        let cancel = CancellationToken::new();
        let created = IssueFilter {
            sort: IssueSort::Created,
            ..IssueFilter::default()
        };
        t.list(&created, &cancel).await?;
        assert!(query_of(&mock.seen()[0]).contains("orderBy: createdAt"));
        let by_priority = IssueFilter {
            sort: IssueSort::Priority,
            limit: 3,
            ..IssueFilter::default()
        };
        let keys: Vec<_> = t
            .list(&by_priority, &cancel)
            .await?
            .into_iter()
            .map(|i| i.key)
            .collect();
        // Urgent first, medium ties in listed order, unprioritised cut by the limit.
        assert_eq!(keys, ["ENG-3", "ENG-2", "ENG-4"]);
        Ok(())
    }

    #[tokio::test]
    async fn priorities_are_the_fixed_five_and_set_priority_sends_the_number() -> TestResult {
        let mock = Mock::start(|seen| {
            let query = query_of(seen);
            if query.contains("issueUpdate") {
                data(json!({ "issueUpdate": { "success": true } }))
            } else {
                data(json!({ "issue": full_node() }))
            }
        })
        .await?;
        let t = tracker(&mock)?;
        let cancel = CancellationToken::new();
        let list = t.priorities(&cancel).await?;
        let named: Vec<_> = list
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("1", "Urgent"),
                ("2", "High"),
                ("3", "Medium"),
                ("4", "Low"),
                ("0", "No priority")
            ]
        );
        t.set_priority("ENG-7", Some("1"), &cancel).await?;
        t.set_priority("ENG-7", None, &cancel).await?;
        let sent: Vec<Value> = mock
            .seen()
            .iter()
            .filter(|seen| query_of(seen).contains("issueUpdate"))
            .map(|seen| seen.json()["variables"]["input"].clone())
            .collect();
        assert_eq!(sent, [json!({ "priority": 1 }), json!({ "priority": 0 })]);
        let bad = t.set_priority("ENG-7", Some("9"), &cancel).await;
        assert!(matches!(bad, Err(IssueError::Invalid(_))));
        Ok(())
    }

    fn ids(count: usize) -> Vec<Value> {
        (0..count)
            .map(|n| json!({ "id": format!("i{n}") }))
            .collect()
    }

    #[tokio::test]
    async fn counts_page_ids_and_stop_at_a_thousand() -> TestResult {
        let mock = Mock::start(|seen| {
            let filter = seen.json()["variables"]["filter"].to_string();
            let after = seen.json()["variables"]["after"]
                .as_str()
                .map(str::to_owned);
            // Open: 300 in two pages. Assigned: endless pages of 250.
            if filter.contains("isMe") {
                return data(json!({ "issues": { "nodes": ids(250),
                    "pageInfo": { "hasNextPage": true, "endCursor": "more" } } }));
            }
            match after.as_deref() {
                None => data(json!({ "issues": { "nodes": ids(250),
                    "pageInfo": { "hasNextPage": true, "endCursor": "c1" } } })),
                _ => data(json!({ "issues": { "nodes": ids(50),
                    "pageInfo": { "hasNextPage": false, "endCursor": null } } })),
            }
        })
        .await?;
        let counts = tracker(&mock)?.counts(&CancellationToken::new()).await?;
        assert_eq!(counts.open, Some(IssueCount::exact(300)));
        assert_eq!(
            counts.assigned,
            Some(IssueCount {
                count: 1000,
                at_least: true
            })
        );
        assert!(counts.closed.is_none() && counts.all.is_none());
        let seen = mock.seen();
        let first = &seen[0];
        assert!(query_of(first).contains("first: 250") && !query_of(first).contains("identifier"));
        Ok(())
    }

    #[tokio::test]
    async fn a_rate_limit_leaves_the_counts_out_instead_of_failing() -> TestResult {
        for (status, body) in [
            (429_u16, json!({}).to_string()),
            (
                400,
                json!({ "errors": [{ "message": "slow down", "extensions": { "code": "RATELIMITED" } }] })
                    .to_string(),
            ),
        ] {
            let mock = Mock::start(move |_| (status, body.clone())).await?;
            let counts = tracker(&mock)?.counts(&CancellationToken::new()).await?;
            assert_eq!(counts, IssueCounts::default());
        }
        Ok(())
    }

    #[test]
    fn unknown_history_kinds_become_other() {
        let entries = activity_of(
            &json!({ "createdAt": "2026-01-01T00:00:00Z", "toTitle": "New", "archived": true }),
        );
        let texts: Vec<_> = entries.iter().map(|entry| entry.change.clone()).collect();
        assert_eq!(
            texts,
            [
                IssueChange::Other {
                    text: "Renamed to New".to_owned()
                },
                IssueChange::Other {
                    text: "Archived".to_owned()
                },
            ]
        );
    }

    #[test]
    fn description_edits_relations_and_attachments_are_worded_and_bursts_fold() {
        let other = |text: &str| IssueChange::Other {
            text: text.to_owned(),
        };
        let node = json!({
            "createdAt": "2026-01-01T00:00:00Z",
            "creator": { "displayName": "ana" },
            "history": { "nodes": [
                { "createdAt": "2026-01-01T00:01:00Z", "actor": { "displayName": "ana" },
                  "relationChanges": [
                      { "identifier": "PLA-2", "type": "ab" },
                      { "identifier": "PLA-3", "type": "zz" }
                  ] },
                { "createdAt": "2026-01-01T00:02:00Z", "actor": { "displayName": "ana" },
                  "updatedDescription": true },
                { "createdAt": "2026-01-01T00:03:00Z", "actor": { "displayName": "ana" },
                  "updatedDescription": true },
                { "createdAt": "2026-01-01T00:04:00Z", "actor": { "displayName": "ana" },
                  "attachment": { "title": "PR #7" } }
            ] }
        });
        let changes: Vec<_> = history(&node)
            .into_iter()
            .map(|entry| entry.change)
            .collect();
        assert_eq!(
            changes,
            [
                IssueChange::Opened,
                other("Marked as blocked by PLA-2"),
                other("Relation with PLA-3 changed"),
                other("Edited the description"),
                other("Attached PR #7"),
            ]
        );
    }

    #[tokio::test]
    async fn every_page_of_changed_issues_is_read() -> TestResult {
        let issue = |number: u64| {
            let mut issue = node(&format!("ENG-{number}"), ("s", "Todo", "unstarted"));
            issue["createdAt"] = json!(format!(
                "2026-01-01T{:02}:{:02}:00.000Z",
                number / 60,
                number % 60
            ));
            issue["creator"] = json!({ "id": "u-1", "displayName": "alice", "name": "Alice A" });
            issue
        };
        let mock = Mock::start(move |seen| {
            // Newest first, as Linear lists them.
            let (numbers, next) = match seen.json()["variables"]["after"].as_str() {
                None => (21..=120, Some("C1")),
                Some(_) => (1..=20, None),
            };
            let nodes: Vec<Value> = numbers.rev().map(issue).collect();
            data(json!({ "issues": { "nodes": nodes,
                "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next } } }))
        })
        .await?;
        let changed = tracker(&mock)?
            .changed_since(1_767_225_600_000, &CancellationToken::new())
            .await?;
        assert!(changed.sees_label_changes);
        let keys: Vec<String> = changed.issues.iter().map(|i| i.key.clone()).collect();
        let want: Vec<String> = (1..=120).map(|n| format!("ENG-{n}")).collect();
        assert_eq!(keys, want);
        let oldest = &changed.issues[0];
        assert_eq!(
            oldest.opened_by.as_ref().map(|u| u.id.as_str()),
            Some("u-1")
        );
        assert_eq!(
            oldest.created_at.as_deref(),
            Some("2026-01-01T00:01:00.000Z")
        );
        assert_eq!(oldest.labels, vec![IssueLabel::named("Bug")]);
        let seen = mock.seen();
        assert_eq!(seen.len(), 2);
        assert!(query_of(&seen[0]).contains("creator { id displayName name avatarUrl }"));
        assert_eq!(
            seen[0].json()["variables"]["filter"],
            json!({
                "and": [
                    { "team": { "key": { "eq": "ENG" } } },
                    { "state": { "type": { "in": ["triage", "backlog", "unstarted", "started"] } } },
                ],
                "updatedAt": { "gte": "2026-01-01T00:00:00Z" },
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_signed_in_account_reads_as_an_author_does() -> TestResult {
        let who = json!({ "id": "u-1", "displayName": "alice", "name": "Alice A",
            "avatarUrl": null });
        let viewer = who.clone();
        let mock = Mock::start(move |_| data(json!({ "viewer": viewer }))).await?;
        let me = tracker(&mock)?
            .signed_in_user(&CancellationToken::new())
            .await?;
        let mut issue = node("ENG-1", ("s", "Todo", "unstarted"));
        issue["creator"] = who;
        assert_eq!(summary(&issue)?.opened_by, Some(me));
        // An integration's issue has no creator.
        issue["creator"] = Value::Null;
        assert_eq!(summary(&issue)?.opened_by, None);
        Ok(())
    }
}
