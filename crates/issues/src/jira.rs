//! Jira Cloud through its REST API v3, signed in with an Atlassian email and API token from the
//! secret store.
//!
//! A tracker is bound to one site (`acme.atlassian.net`) and one project (its key, `ENG`):
//! listings are that project's issues, new issues are filed there, and transitions are the
//! workflow moves Jira offers for the issue. Descriptions and comments are Atlassian Document
//! Format (ADF) JSON; [`adf_to_text`] and [`text_to_adf`] convert to and from plain text.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use ot_agents::secrets::SecretStore;
use ot_store::domain::{
    Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts,
    IssueCycle, IssueEstimate, IssueFilter, IssueLabel, IssueParent, IssuePermissions,
    IssuePriority, IssuePriorityRank, IssueSort, IssueState, IssueStateCategory, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, IssueType, IssueUser, JiraProject, NewIssue,
    RepositoryId,
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::credentials::{self, TrackerCredential};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, checked_assignees, checked_labels,
    checked_new_issue, comment_body, http,
};

/// The fields every listed issue is read with, before the site's sprint and story-points fields.
const SUMMARY_FIELDS: &str =
    "summary,status,assignee,labels,updated,created,creator,priority,parent";

/// How long one count may take: Jira's approximate-count endpoint is slow at times, and a badge
/// is not worth a long wait.
const COUNT_TIMEOUT: Duration = Duration::from_secs(4);

/// The `schema.custom` of Jira's sprint field.
const SPRINT_SCHEMA: &str = "com.pyxis.greenhopper.jira:gh-sprint";

/// The names of the story-points field, best first: classic projects and team-managed ones.
const POINTS_NAMES: [&str; 2] = ["Story Points", "Story point estimate"];

/// Issues asked for per page of [`JiraTracker::changed_since`]; Jira may send fewer.
const CHANGED_PAGE: usize = 100;

/// Labels per page of the site's label list (Jira's largest).
const LABEL_PAGE: usize = 1000;

/// Users per page of the assignable-user search.
const USER_PAGE: usize = 100;

/// What the Jira adapter can do beyond reading, commenting, moving and filing: the two pickers,
/// priority, parent, history and counts. `cycle` (sprint) and `estimate` (story points) depend
/// on the site having those custom fields: [`capabilities_for`] turns them on.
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
    project: false,
    cycle: false,
    estimate: false,
    parent: true,
    activity: true,
    counts: true,
};

/// The custom fields a site has, resolved from `/rest/api/3/field`: their ids differ per site.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SiteFields {
    /// The id of the sprint field (`customfield_10020`).
    sprint: Option<String>,
    /// The id of the story-points field (`customfield_10016`).
    points: Option<String>,
}

/// The site fields resolved so far, by the site's base URL. Trackers are rebuilt for each
/// request, so the cache outlives them; only a successful lookup is kept.
static SITE_FIELDS: LazyLock<Mutex<HashMap<String, Arc<SiteFields>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The site's priorities, by base URL, for turning a priority filter into names.
static SITE_PRIORITIES: LazyLock<Mutex<HashMap<String, Arc<Vec<IssuePriority>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// [`CAPABILITIES`] with sprint and estimate on only where the site has the field.
fn capabilities_for(site: &SiteFields) -> IssueCapabilities {
    IssueCapabilities {
        cycle: site.sprint.is_some(),
        estimate: site.points.is_some(),
        ..CAPABILITIES
    }
}

/// The sprint and story-points fields among `/rest/api/3/field`'s answer: the sprint by its
/// schema, story points by name among the number fields. A site without one gets `None`.
fn site_fields_of(body: &Value) -> SiteFields {
    let fields: &[Value] = body.as_array().map_or(&[], Vec::as_slice);
    let id_of = |field: &Value| owned(field, "/id");
    let sprint = fields
        .iter()
        .find(|field| text(field, "/schema/custom") == Some(SPRINT_SCHEMA))
        .and_then(id_of);
    let points = POINTS_NAMES.iter().find_map(|name| {
        fields
            .iter()
            .find(|field| {
                text(field, "/name").is_some_and(|n| n.eq_ignore_ascii_case(name))
                    && field.get("custom").and_then(Value::as_bool) != Some(false)
                    && text(field, "/schema/type").is_none_or(|kind| kind == "number")
            })
            .and_then(id_of)
    });
    SiteFields { sprint, points }
}

/// The fields to read an issue with on a site.
fn read_fields(site: &SiteFields) -> String {
    let mut fields = SUMMARY_FIELDS.to_owned();
    for id in [&site.sprint, &site.points].into_iter().flatten() {
        fields.push(',');
        fields.push_str(id);
    }
    fields
}

/// Where a Jira priority name ranks, for the names Jira ships with and their usual relatives.
fn rank_of_name(name: &str) -> Option<IssuePriorityRank> {
    Some(match name.trim().to_lowercase().as_str() {
        "highest" | "blocker" | "critical" | "urgent" => IssuePriorityRank::Urgent,
        "high" | "major" => IssuePriorityRank::High,
        "medium" | "normal" => IssuePriorityRank::Medium,
        "low" | "lowest" | "minor" | "trivial" => IssuePriorityRank::Low,
        _ => return None,
    })
}

/// An issue's priority node as a priority. A name that is not a known one ranks Medium here;
/// [`priorities_of`] places those by position instead.
fn priority_of(node: &Value) -> Option<IssuePriority> {
    let name = owned(node, "/name")?;
    Some(IssuePriority {
        id: owned(node, "/id").unwrap_or_default(),
        rank: rank_of_name(&name).unwrap_or(IssuePriorityRank::Medium),
        name,
    })
}

/// An issue's `issuetype` node (Bug, Story, Task, Epic) as an issue type. Jira gives a type no
/// colour, only an icon.
fn issue_type_of(node: &Value) -> Option<IssueType> {
    Some(IssueType {
        id: owned(node, "/id").unwrap_or_default(),
        name: owned(node, "/name").filter(|name| !name.is_empty())?,
        description: owned(node, "/description").filter(|text| !text.is_empty()),
        color: None,
    })
}

/// The site's priorities from `GET /rest/api/3/priority`, which lists the highest first. A
/// name ranks by [`rank_of_name`]; any other by its place in the list (first Urgent, last Low).
fn priorities_of(body: &Value) -> Vec<IssuePriority> {
    let nodes = body.as_array().map_or(&[][..], Vec::as_slice);
    let last = nodes.len().saturating_sub(1).max(1);
    nodes
        .iter()
        .enumerate()
        .filter_map(|(at, node)| {
            let name = owned(node, "/name")?;
            let rank = rank_of_name(&name).unwrap_or(match at * 3 / last {
                0 => IssuePriorityRank::Urgent,
                1 => IssuePriorityRank::High,
                2 => IssuePriorityRank::Medium,
                _ => IssuePriorityRank::Low,
            });
            Some(IssuePriority {
                id: owned(node, "/id").unwrap_or_default(),
                name,
                rank,
            })
        })
        .collect()
}

/// The sprint field's value (an array of sprints) as a cycle: the active sprint, else the
/// latest one listed.
fn sprint_of(value: &Value) -> Option<IssueCycle> {
    let sprints = value.as_array()?;
    let sprint = sprints
        .iter()
        .find(|sprint| text(sprint, "/state").is_some_and(|s| s.eq_ignore_ascii_case("active")))
        .or_else(|| sprints.last())?;
    Some(IssueCycle {
        name: owned(sprint, "/name")?,
        ends_at: owned(sprint, "/endDate"),
    })
}

/// The story-points field's value as an estimate.
fn estimate_of(value: &Value) -> Option<IssueEstimate> {
    Some(IssueEstimate {
        value: value.as_f64()?,
        unit: Some("points".to_owned()),
    })
}

/// An issue's parent node as a parent.
fn parent_of(base_url: &str, node: &Value) -> Option<IssueParent> {
    let key = owned(node, "/key")?;
    Some(IssueParent {
        title: owned(node, "/fields/summary").unwrap_or_default(),
        url: format!("{base_url}/browse/{key}"),
        key,
    })
}

/// A changelog field value as a line of text: empty is "none".
fn change_text(value: Option<&str>) -> &str {
    value.filter(|v| !v.is_empty()).unwrap_or("none")
}

/// An issue's history, oldest first: a [`IssueChange::Opened`] by the reporter, then each
/// changelog item (status, assignee, labels, anything else as text).
fn activity_of(node: &Value) -> Vec<IssueActivity> {
    let fields = node.get("fields").unwrap_or(&Value::Null);
    let mut activity = vec![IssueActivity {
        actor: owned(fields, "/reporter/displayName"),
        at: owned(fields, "/created"),
        change: IssueChange::Opened,
    }];
    let histories = node
        .pointer("/changelog/histories")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for history in histories {
        let actor = owned(history, "/author/displayName");
        let at = owned(history, "/created");
        let items = history
            .get("items")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for item in items {
            let from = text(item, "/fromString").filter(|v| !v.is_empty());
            let to = text(item, "/toString").filter(|v| !v.is_empty());
            let changes: Vec<IssueChange> =
                match text(item, "/field").unwrap_or_default() {
                    "status" => to
                        .map(|to| IssueChange::StateChanged {
                            from: from.map(str::to_owned),
                            to: to.to_owned(),
                        })
                        .into_iter()
                        .collect(),
                    "assignee" => from
                        .map(|name| IssueChange::AssigneeRemoved {
                            assignee: name.to_owned(),
                        })
                        .into_iter()
                        .chain(to.map(|name| IssueChange::AssigneeAdded {
                            assignee: name.to_owned(),
                        }))
                        .collect(),
                    // Labels are space-separated before and after: the difference is the change.
                    "labels" => {
                        let before: Vec<&str> =
                            from.unwrap_or_default().split_whitespace().collect();
                        let after: Vec<&str> = to.unwrap_or_default().split_whitespace().collect();
                        before
                            .iter()
                            .filter(|label| !after.contains(label))
                            .map(|label| IssueChange::LabelRemoved {
                                label: (*label).to_owned(),
                            })
                            .chain(after.iter().filter(|label| !before.contains(label)).map(
                                |label| IssueChange::LabelAdded {
                                    label: (*label).to_owned(),
                                },
                            ))
                            .collect()
                    }
                    other => vec![IssueChange::Other {
                        text: format!(
                            "{other}: {} \u{2192} {}",
                            change_text(from),
                            change_text(to)
                        ),
                    }],
                };
            activity.extend(changes.into_iter().map(|change| IssueActivity {
                actor: actor.clone(),
                at: at.clone(),
                change,
            }));
        }
    }
    activity
}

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
    /// How long one count may take before it is left out.
    count_timeout: Duration,
}

/// Escape `text` for the inside of a JQL string literal.
fn jql_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The names of the site's priorities that rank `rank`, from its list; Jira's own names when
/// the list is unknown.
fn priority_names(rank: IssuePriorityRank, priorities: &[IssuePriority]) -> Vec<String> {
    let known: Vec<String> = priorities
        .iter()
        .filter(|priority| priority.rank == rank)
        .map(|priority| priority.name.clone())
        .collect();
    if !known.is_empty() {
        return known;
    }
    match rank {
        IssuePriorityRank::Urgent => vec!["Highest".to_owned()],
        IssuePriorityRank::High => vec!["High".to_owned()],
        IssuePriorityRank::Medium => vec!["Medium".to_owned()],
        IssuePriorityRank::Low => vec!["Low".to_owned(), "Lowest".to_owned()],
        IssuePriorityRank::None => Vec::new(),
    }
}

/// The JQL conditions of a listing of a project's issues, without an order. `priorities` is the
/// site's list, to turn a priority filter back into its names.
fn jql_where(project: &str, filter: &IssueFilter, priorities: &[IssuePriority]) -> String {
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
    match filter.priority {
        Some(IssuePriorityRank::None) => clauses.push("priority is EMPTY".to_owned()),
        Some(rank) => {
            let names: Vec<String> = priority_names(rank, priorities)
                .iter()
                .map(|name| format!("\"{}\"", jql_escape(name)))
                .collect();
            clauses.push(format!("priority in ({})", names.join(", ")));
        }
        None => {}
    }
    clauses.join(" AND ")
}

/// The JQL for a listing of a project's issues.
fn jql(project: &str, filter: &IssueFilter, priorities: &[IssuePriority]) -> String {
    let order = match filter.sort {
        IssueSort::Updated => "updated DESC",
        IssueSort::Created => "created DESC",
        IssueSort::Priority => "priority DESC, updated DESC",
    };
    format!(
        "{} ORDER BY {order}",
        jql_where(project, filter, priorities)
    )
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
fn summary(base_url: &str, node: &Value, site: &SiteFields) -> Result<IssueSummary, IssueError> {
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
        created_at: owned(fields, "/created"),
        // Not the reporter, whom whoever files or edits the issue may choose.
        opened_by: fields.get("creator").and_then(user),
        priority: fields.get("priority").and_then(priority_of),
        project: None,
        cycle: site
            .sprint
            .as_ref()
            .and_then(|id| fields.get(id))
            .and_then(sprint_of),
        estimate: site
            .points
            .as_ref()
            .and_then(|id| fields.get(id))
            .and_then(estimate_of),
        parent: fields
            .get("parent")
            .and_then(|parent| parent_of(base_url, parent)),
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
fn issue(base_url: &str, node: &Value, site: &SiteFields) -> Result<Issue, IssueError> {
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
        reporter: owned(fields, "/reporter/displayName"),
        comments,
        issue_type: fields.get("issuetype").and_then(issue_type_of),
        capabilities: capabilities_for(site),
        permissions: PERMISSIONS,
        activity: activity_of(node),
        ..Issue::new(summary(base_url, node, site)?)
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
            count_timeout: COUNT_TIMEOUT,
        }
    }

    /// The same tracker talking to `url` instead of `https://<site>` (tests point it at a local
    /// server).
    #[must_use]
    pub fn with_base_url(mut self, url: &str) -> Self {
        self.base_url = url.trim_end_matches('/').to_owned();
        self
    }

    async fn credential(&self) -> Result<TrackerCredential, IssueError> {
        let (site, repository) = (self.site.clone(), self.repository);
        ot_agents::secrets::blocking(&self.secrets, move |store| {
            credentials::read(store, IssueTrackerKind::Jira, &site, repository)
        })
        .await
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
        let credential = self.credential().await?;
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

    /// The site's sprint and story-points fields, looked up once and kept. A lookup that fails
    /// (other than by cancelling) reads as a site with neither, and is tried again next time,
    /// so listing never depends on it.
    async fn site_fields(&self, cancel: &CancellationToken) -> Result<Arc<SiteFields>, IssueError> {
        if let Some(site) = self.cached_fields() {
            return Ok(site);
        }
        match self
            .call(Method::GET, "/rest/api/3/field", None, None, cancel)
            .await
        {
            Ok(body) => {
                let site = Arc::new(site_fields_of(&body));
                SITE_FIELDS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(self.base_url.clone(), Arc::clone(&site));
                Ok(site)
            }
            Err(IssueError::Cancelled) => Err(IssueError::Cancelled),
            Err(_) => Ok(Arc::new(SiteFields::default())),
        }
    }

    /// The site's fields if they were looked up already.
    fn cached_fields(&self) -> Option<Arc<SiteFields>> {
        SITE_FIELDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.base_url)
            .cloned()
    }

    /// The site's priorities, highest first, looked up once and kept.
    async fn priority_list(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Arc<Vec<IssuePriority>>, IssueError> {
        if let Some(list) = SITE_PRIORITIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.base_url)
            .cloned()
        {
            return Ok(list);
        }
        let body = self
            .call(Method::GET, "/rest/api/3/priority", None, None, cancel)
            .await?;
        let list = Arc::new(priorities_of(&body));
        SITE_PRIORITIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.base_url.clone(), Arc::clone(&list));
        Ok(list)
    }

    /// The priorities a filter needs to name, when it filters by one: empty (so Jira's own names
    /// apply) when it does not or the list cannot be read.
    async fn priorities_for(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Arc<Vec<IssuePriority>>, IssueError> {
        if filter.priority.is_none() {
            return Ok(Arc::default());
        }
        match self.priority_list(cancel).await {
            Err(IssueError::Cancelled) => Err(IssueError::Cancelled),
            Err(_) => Ok(Arc::default()),
            Ok(list) => Ok(list),
        }
    }

    /// How many issues `filter` admits, approximately; `None` when Jira is slow, refuses or
    /// fails, so one tab's badge never costs the others.
    async fn count(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Option<IssueCount>, IssueError> {
        let request = self.call(
            Method::POST,
            "/rest/api/3/search/approximate-count",
            Some(json!({ "jql": jql_where(&self.project, filter, &[]) })),
            None,
            cancel,
        );
        match tokio::time::timeout(self.count_timeout, request).await {
            Ok(Ok(body)) => Ok(body
                .get("count")
                .and_then(Value::as_u64)
                .map(IssueCount::exact)),
            Ok(Err(IssueError::Cancelled)) => Err(IssueError::Cancelled),
            Ok(Err(_)) | Err(_) => Ok(None),
        }
    }

    /// Issue `key` as a summary.
    async fn issue_summary(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let site = self.site_fields(cancel).await?;
        let path = format!("{}?fields={}", Self::issue_path(key)?, read_fields(&site));
        let node = self
            .call(Method::GET, &path, None, Some(key), cancel)
            .await?;
        summary(&self.base_url, &node, &site)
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
            let site = self.site_fields(cancel).await?;
            let priorities = self.priorities_for(filter, cancel).await?;
            let fields: Vec<String> = read_fields(&site).split(',').map(str::to_owned).collect();
            let body = self
                .call(
                    Method::POST,
                    "/rest/api/3/search/jql",
                    Some(json!({
                        "jql": jql(&self.project, filter, &priorities),
                        "maxResults": filter.capped_limit(),
                        "fields": fields,
                    })),
                    None,
                    cancel,
                )
                .await?;
            body.get("issues")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|node| summary(&self.base_url, node, &site))
                .collect()
        })
    }

    fn changed_since<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(async move {
            self.require_project()?;
            let site = self.site_fields(cancel).await?;
            let fields: Vec<String> = read_fields(&site).split(',').map(str::to_owned).collect();
            // A bare number is milliseconds since the epoch. A written date would be read in the
            // account's own time zone, to the minute.
            let jql = format!(
                "{} AND updated >= {since} ORDER BY created ASC",
                jql_where(&self.project, &IssueFilter::default(), &[])
            );
            let mut issues = Vec::new();
            let mut token: Option<String> = None;
            loop {
                let mut body = json!({ "jql": jql, "maxResults": CHANGED_PAGE, "fields": fields });
                if let Some(token) = &token {
                    body["nextPageToken"] = json!(token);
                }
                let page = self
                    .call(
                        Method::POST,
                        "/rest/api/3/search/jql",
                        Some(body),
                        None,
                        cancel,
                    )
                    .await?;
                for node in page
                    .get("issues")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    issues.push(summary(&self.base_url, node, &site)?);
                }
                // The last page has no token.
                let next = owned(&page, "/nextPageToken").filter(|next| !next.is_empty());
                if next.is_none() {
                    return Ok(ChangedIssues::new(issues));
                }
                if next == token {
                    return Err(IssueError::Failed(
                        "Jira sent the same page twice".to_owned(),
                    ));
                }
                token = next;
            }
        })
    }

    fn signed_in_user<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(async move {
            let body = self
                .call(Method::GET, "/rest/api/3/myself", None, None, cancel)
                .await?;
            user(&body)
                .ok_or_else(|| IssueError::Failed("Jira did not say who is signed in".to_owned()))
        })
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let site = self.site_fields(cancel).await?;
            let path = format!(
                "{}?fields={},issuetype,description,reporter,comment&expand=changelog",
                Self::issue_path(key)?,
                read_fields(&site)
            );
            let node = self
                .call(Method::GET, &path, None, Some(key), cancel)
                .await?;
            issue(&self.base_url, &node, &site)
        })
    }

    /// Sprint and estimate are on once the site's fields are resolved (the first listing or
    /// read does it) and it has them; until then they are off.
    fn capabilities(&self) -> IssueCapabilities {
        self.cached_fields()
            .map_or(CAPABILITIES, |site| capabilities_for(&site))
    }

    fn priorities<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssuePriority>, IssueError>> {
        Box::pin(async move { Ok(self.priority_list(cancel).await?.as_ref().clone()) })
    }

    fn set_priority<'a>(
        &'a self,
        key: &'a str,
        priority_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let path = Self::issue_path(key)?;
            let id = priority_id.map(str::trim).filter(|id| !id.is_empty());
            let priority = id.map_or(Value::Null, |id| json!({ "id": id }));
            let sent = self
                .call(
                    Method::PUT,
                    &path,
                    Some(json!({ "fields": { "priority": priority } })),
                    Some(key),
                    cancel,
                )
                .await;
            match (sent, id) {
                (Ok(_), _) => {}
                // Many Jira projects require a priority, so clearing one can be refused.
                (Err(IssueError::Failed(why)), None) => {
                    return Err(IssueError::Invalid(format!(
                        "Jira would not clear the priority ({why}): choose one instead"
                    )));
                }
                (Err(err), _) => return Err(err),
            }
            self.reread(key, cancel).await
        })
    }

    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(async move {
            self.require_project()?;
            let tab = |state, assignee: Option<&str>| IssueFilter {
                state,
                assignee: assignee.map(str::to_owned),
                ..IssueFilter::default()
            };
            let open = tab(IssueStateFilter::Open, None);
            let assigned = tab(IssueStateFilter::Open, Some("@me"));
            let closed = tab(IssueStateFilter::Closed, None);
            let all = tab(IssueStateFilter::All, None);
            // One call per tab, together: each is allowed a few seconds and may come back empty.
            let (open, assigned, closed, all) = tokio::join!(
                self.count(&open, cancel),
                self.count(&assigned, cancel),
                self.count(&closed, cancel),
                self.count(&all, cancel),
            );
            Ok(IssueCounts {
                open: open?,
                assigned: assigned?,
                closed: closed?,
                all: all?,
            })
        })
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
    const SUMMARY_TARGET: &str = "/rest/api/3/issue/ENG-1?fields=summary,status,assignee,labels,updated,created,creator,priority,parent";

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

    /// The requests the mock saw, less the one-time lookup of the site's custom fields.
    fn calls(mock: &Mock) -> Vec<crate::http::mock::Seen> {
        mock.seen()
            .into_iter()
            .filter(|seen| seen.target != "/rest/api/3/field")
            .collect()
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
        // Priority, parent, history and counts are the site-independent extras; sprint and
        // estimate wait for the site's fields.
        assert!(caps.priority && caps.set_priority && caps.parent && caps.activity && caps.counts);
        assert!(!caps.cycle && !caps.estimate && !caps.project);
        assert_eq!(
            IssueCapabilities {
                set_labels: false,
                set_assignees: false,
                priority: false,
                set_priority: false,
                parent: false,
                activity: false,
                counts: false,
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
        let seen = calls(&mock);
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
        let seen = calls(&mock);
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
        let seen = calls(&mock);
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
        assert_eq!(
            calls(&mock)[0].json(),
            json!({ "fields": { "labels": [] } })
        );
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
        assert!(calls(&mock).is_empty());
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
        assert_eq!(calls(&mock).len(), 4, "each write is read back");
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
        assert!(calls(&mock).is_empty());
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
        let seen = calls(&mock);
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
            jql("ENG", &IssueFilter::default(), &[]),
            "project = \"ENG\" AND statusCategory != Done ORDER BY updated DESC"
        );
        let closed = IssueFilter {
            state: IssueStateFilter::Closed,
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &closed, &[]),
            "project = \"ENG\" AND statusCategory = Done ORDER BY updated DESC"
        );
        let all = IssueFilter {
            state: IssueStateFilter::All,
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &all, &[]),
            "project = \"ENG\" ORDER BY updated DESC"
        );
        let full = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("@me".to_owned()),
            labels: vec!["bug".to_owned(), "ui".to_owned()],
            query: "crash".to_owned(),
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &full, &[]),
            "project = \"ENG\" AND assignee = currentUser() AND labels = \"bug\" AND \
             labels = \"ui\" AND text ~ \"crash\" ORDER BY updated DESC"
        );
        let named = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("Alice".to_owned()),
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &named, &[]),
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
            jql("E\"NG", &filter, &[]),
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
        let seen = calls(&mock);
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
                "fields": ["summary", "status", "assignee", "labels", "updated", "created", "creator", "priority", "parent"],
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
            issue.summary.created_at.as_deref(),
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
            calls(&mock)[0].target,
            "/rest/api/3/issue/ENG-1?fields=summary,status,assignee,labels,updated,created,creator,priority,\
             parent,issuetype,description,reporter,comment&expand=changelog"
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_the_issue_type() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-1", ("To Do", "new"));
            issue["fields"]["issuetype"] = json!({
                "self": "https://acme.atlassian.net/rest/api/3/issuetype/10004",
                "id": "10004",
                "description": "A problem which impairs or prevents the functions of the product.",
                "iconUrl": "https://acme.atlassian.net/images/icons/issuetypes/bug.svg",
                "name": "Bug",
                "subtask": false,
                "hierarchyLevel": 0,
            });
            ok(&issue)
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-1", &CancellationToken::new())
            .await?;
        assert_eq!(
            issue.issue_type,
            Some(IssueType {
                id: "10004".to_owned(),
                name: "Bug".to_owned(),
                description: Some(
                    "A problem which impairs or prevents the functions of the product.".to_owned()
                ),
                color: None,
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_without_an_issue_type_has_none() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-1", ("To Do", "new"));
            issue["fields"]["issuetype"] = Value::Null;
            ok(&issue)
        })
        .await?;
        let tracker = tracker(&mock)?;
        let issue = tracker.get("ENG-1", &CancellationToken::new()).await?;
        assert_eq!(issue.issue_type, None);
        // Reading a type is not changing one: the picker stays off.
        assert!(!tracker.capabilities().issue_types);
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
        let seen = calls(&mock);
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
        assert_eq!(
            calls(&mock)[0].target,
            "/rest/api/3/issue/ENG-1/transitions"
        );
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
        let seen = calls(&mock);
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
        assert!(calls(&mock).iter().all(|seen| seen.method == "GET"));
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
        let seen = calls(&mock);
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
            "/rest/api/3/issue/ENG-9?fields=summary,status,assignee,labels,updated,created,creator,priority,parent"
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
        let seen = calls(&mock);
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
        assert!(calls(&mock).is_empty());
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
        assert!(calls(&mock).is_empty(), "nothing is sent without a login");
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
            calls(&mock)[0].target,
            "/rest/api/3/project/search?maxResults=100&orderBy=name"
        );
        Ok(())
    }

    /// The site's `/rest/api/3/field` answer, as recorded from a Jira Cloud site.
    fn field_list() -> Value {
        json!([
            { "id": "summary", "name": "Summary", "custom": false,
              "schema": { "type": "string", "system": "summary" } },
            { "id": "customfield_10016", "name": "Story point estimate", "custom": true,
              "schema": { "type": "number",
                  "custom": "com.atlassian.jira.plugin.system.customfieldtypes:float" } },
            { "id": "customfield_10020", "name": "Sprint", "custom": true,
              "schema": { "type": "array", "items": "json",
                  "custom": "com.pyxis.greenhopper.jira:gh-sprint" } },
            { "id": "customfield_10030", "name": "Story Points", "custom": true,
              "schema": { "type": "number",
                  "custom": "com.atlassian.jira.plugin.system.customfieldtypes:float" } },
        ])
    }

    #[test]
    fn site_fields_resolve_sprint_by_schema_and_points_by_name() {
        let site = site_fields_of(&field_list());
        assert_eq!(site.sprint.as_deref(), Some("customfield_10020"));
        // "Story Points" wins over "Story point estimate".
        assert_eq!(site.points.as_deref(), Some("customfield_10030"));
        let team = json!([{ "id": "customfield_10016", "name": "Story point estimate",
            "custom": true, "schema": { "type": "number" } }]);
        assert_eq!(
            site_fields_of(&team),
            SiteFields {
                sprint: None,
                points: Some("customfield_10016".to_owned())
            }
        );
        assert_eq!(site_fields_of(&json!([])), SiteFields::default());
        assert_eq!(site_fields_of(&Value::Null), SiteFields::default());
    }

    #[tokio::test]
    async fn custom_fields_are_looked_up_once_and_mapped() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target == "/rest/api/3/field" {
                return ok(&field_list());
            }
            let mut issue = node("ENG-1", ("To Do", "new"));
            issue["fields"]["priority"] = json!({ "id": "1", "name": "Highest" });
            issue["fields"]["parent"] =
                json!({ "key": "ENG-0", "fields": { "summary": "The epic" } });
            issue["fields"]["customfield_10020"] = json!([
                { "id": 1, "name": "Sprint 1", "state": "closed", "endDate": "2026-11-01T00:00:00.000Z" },
                { "id": 2, "name": "Sprint 2", "state": "active", "endDate": "2026-12-15T00:00:00.000Z" },
                { "id": 3, "name": "Sprint 3", "state": "future" },
            ]);
            issue["fields"]["customfield_10030"] = json!(5.0);
            ok(&json!({ "issues": [issue] }))
        })
        .await?;
        let tracker = tracker(&mock)?;
        assert!(!tracker.capabilities().cycle, "unresolved until first use");
        let cancel = CancellationToken::new();
        let first = tracker.list(&IssueFilter::default(), &cancel).await?;
        tracker.list(&IssueFilter::default(), &cancel).await?;
        let seen = mock.seen();
        let lookups = seen
            .iter()
            .filter(|s| s.target == "/rest/api/3/field")
            .count();
        assert_eq!(lookups, 1, "resolved once per site");
        let searches: Vec<_> = seen.iter().filter(|s| s.method == "POST").collect();
        let fields = searches[0].json()["fields"].clone();
        assert!(fields.as_array().is_some_and(|f| {
            f.contains(&json!("customfield_10020")) && f.contains(&json!("customfield_10030"))
        }));
        let issue = &first[0];
        assert_eq!(
            issue.priority,
            Some(IssuePriority {
                id: "1".to_owned(),
                name: "Highest".to_owned(),
                rank: IssuePriorityRank::Urgent
            })
        );
        assert_eq!(
            issue.cycle,
            Some(IssueCycle {
                name: "Sprint 2".to_owned(),
                ends_at: Some("2026-12-15T00:00:00.000Z".to_owned())
            })
        );
        assert_eq!(
            issue.estimate,
            Some(IssueEstimate {
                value: 5.0,
                unit: Some("points".to_owned())
            })
        );
        assert_eq!(
            issue.parent,
            Some(IssueParent {
                key: "ENG-0".to_owned(),
                title: "The epic".to_owned(),
                url: format!("{}/browse/ENG-0", mock.url)
            })
        );
        let caps = tracker.capabilities();
        assert!(caps.cycle && caps.estimate);
        Ok(())
    }

    #[tokio::test]
    async fn a_site_without_sprint_or_points_still_lists_with_those_off() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target == "/rest/api/3/field" {
                return ok(&json!([{ "id": "summary", "name": "Summary", "custom": false }]));
            }
            if seen.method == "GET" {
                return ok(&node("ENG-1", ("To Do", "new")));
            }
            ok(&json!({ "issues": [node("ENG-1", ("To Do", "new"))] }))
        })
        .await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        let issues = tracker.list(&IssueFilter::default(), &cancel).await?;
        assert_eq!(issues.len(), 1);
        assert_eq!(
            (issues[0].cycle.clone(), issues[0].estimate.clone()),
            (None, None)
        );
        let caps = tracker.capabilities();
        assert!(!caps.cycle && !caps.estimate && caps.priority && caps.counts);
        let issue = tracker.get("ENG-1", &cancel).await?;
        assert!(!issue.capabilities.cycle && !issue.capabilities.estimate);
        assert!(issue.capabilities.activity);
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_field_lookup_does_not_fail_the_listing() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target == "/rest/api/3/field" {
                return (500, "{}".to_owned());
            }
            ok(&json!({ "issues": [node("ENG-1", ("To Do", "new"))] }))
        })
        .await?;
        let issues = tracker(&mock)?
            .list(&IssueFilter::default(), &CancellationToken::new())
            .await?;
        assert_eq!(issues.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn get_maps_reporter_and_a_changelog_oldest_first() -> TestResult {
        let mock = Mock::start(|_| {
            let mut issue = node("ENG-1", ("Done", "done"));
            issue["fields"]["reporter"] = user_node("acc-9", "Rita");
            issue["fields"]["created"] = json!("2026-11-01T09:00:00.000+0000");
            issue["changelog"] = json!({ "histories": [
                { "created": "2026-11-02T09:00:00.000+0000", "author": { "displayName": "Alice" },
                  "items": [
                    { "field": "status", "fromString": "To Do", "toString": "In Progress" },
                    { "field": "assignee", "fromString": null, "toString": "Alice" },
                ] },
                { "created": "2026-11-03T09:00:00.000+0000", "author": { "displayName": "Bob" },
                  "items": [
                    { "field": "labels", "fromString": "bug ui", "toString": "ui backend" },
                    { "field": "assignee", "fromString": "Alice", "toString": "Bob" },
                    { "field": "Fix Version", "fromString": null, "toString": "1.2" },
                ] },
            ] });
            ok(&issue)
        })
        .await?;
        let issue = tracker(&mock)?
            .get("ENG-1", &CancellationToken::new())
            .await?;
        assert_eq!(issue.reporter.as_deref(), Some("Rita"));
        let entry = |actor: &str, at: &str, change| IssueActivity {
            actor: Some(actor.to_owned()),
            at: Some(at.to_owned()),
            change,
        };
        let (d2, d3) = (
            "2026-11-02T09:00:00.000+0000",
            "2026-11-03T09:00:00.000+0000",
        );
        assert_eq!(
            issue.activity,
            vec![
                entry("Rita", "2026-11-01T09:00:00.000+0000", IssueChange::Opened),
                entry(
                    "Alice",
                    d2,
                    IssueChange::StateChanged {
                        from: Some("To Do".to_owned()),
                        to: "In Progress".to_owned()
                    }
                ),
                entry(
                    "Alice",
                    d2,
                    IssueChange::AssigneeAdded {
                        assignee: "Alice".to_owned()
                    }
                ),
                entry(
                    "Bob",
                    d3,
                    IssueChange::LabelRemoved {
                        label: "bug".to_owned()
                    }
                ),
                entry(
                    "Bob",
                    d3,
                    IssueChange::LabelAdded {
                        label: "backend".to_owned()
                    }
                ),
                entry(
                    "Bob",
                    d3,
                    IssueChange::AssigneeRemoved {
                        assignee: "Alice".to_owned()
                    }
                ),
                entry(
                    "Bob",
                    d3,
                    IssueChange::AssigneeAdded {
                        assignee: "Bob".to_owned()
                    }
                ),
                entry(
                    "Bob",
                    d3,
                    IssueChange::Other {
                        text: "Fix Version: none \u{2192} 1.2".to_owned()
                    }
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn priority_names_rank_and_unknown_ones_rank_by_position() {
        let list = priorities_of(&json!([
            { "id": "1", "name": "Highest" },
            { "id": "2", "name": "Blocker" },
            { "id": "3", "name": "High" },
            { "id": "4", "name": "Medium" },
            { "id": "5", "name": "Lowest" },
            { "id": "6", "name": "P7" },
        ]));
        let ranks: Vec<_> = list.iter().map(|p| p.rank).collect();
        assert_eq!(
            ranks,
            [
                IssuePriorityRank::Urgent,
                IssuePriorityRank::Urgent,
                IssuePriorityRank::High,
                IssuePriorityRank::Medium,
                IssuePriorityRank::Low,
                IssuePriorityRank::Low,
            ]
        );
        assert_eq!(list[5].id, "6");
    }

    #[test]
    fn jql_filters_and_sorts_by_priority() {
        let list = priorities_of(&json!([
            { "id": "1", "name": "Highest" },
            { "id": "2", "name": "Blocker" },
            { "id": "4", "name": "Low" },
        ]));
        let urgent = IssueFilter {
            priority: Some(IssuePriorityRank::Urgent),
            sort: IssueSort::Priority,
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &urgent, &list),
            "project = \"ENG\" AND statusCategory != Done AND priority in (\"Highest\", \
             \"Blocker\") ORDER BY priority DESC, updated DESC"
        );
        let none = IssueFilter {
            priority: Some(IssuePriorityRank::None),
            sort: IssueSort::Created,
            ..IssueFilter::default()
        };
        assert_eq!(
            jql("ENG", &none, &list),
            "project = \"ENG\" AND statusCategory != Done AND priority is EMPTY \
             ORDER BY created DESC"
        );
        let high = IssueFilter {
            priority: Some(IssuePriorityRank::High),
            ..IssueFilter::default()
        };
        assert!(jql("ENG", &high, &[]).contains("priority in (\"High\")"));
    }

    #[tokio::test]
    async fn priorities_list_and_filter_use_the_sites_names() -> TestResult {
        let mock = Mock::start(|seen| match seen.target.as_str() {
            "/rest/api/3/priority" => ok(&json!([
                { "id": "1", "name": "Blocker" },
                { "id": "3", "name": "Medium" },
                { "id": "5", "name": "Low" },
            ])),
            "/rest/api/3/field" => ok(&json!([])),
            _ => ok(&json!({ "issues": [] })),
        })
        .await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        let list = tracker.priorities(&cancel).await?;
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].rank, IssuePriorityRank::Urgent);
        let filter = IssueFilter {
            priority: Some(IssuePriorityRank::Urgent),
            ..IssueFilter::default()
        };
        tracker.list(&filter, &cancel).await?;
        let seen = mock.seen();
        let search = seen
            .iter()
            .find(|s| s.target == "/rest/api/3/search/jql")
            .ok_or("no search")?;
        assert!(
            search.json()["jql"]
                .as_str()
                .is_some_and(|q| q.contains("priority in (\"Blocker\")"))
        );
        assert_eq!(
            seen.iter()
                .filter(|s| s.target == "/rest/api/3/priority")
                .count(),
            1,
            "the list is kept"
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_priority_puts_the_id_and_clearing_a_refusal_is_invalid() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.method == "PUT" && seen.json()["fields"]["priority"].is_null() {
                return (
                    400,
                    json!({ "errors": { "priority": "Priority is required." } }).to_string(),
                );
            }
            write_mock(seen)
        })
        .await?;
        let tracker = tracker(&mock)?;
        let cancel = CancellationToken::new();
        tracker.set_priority("ENG-1", Some("2"), &cancel).await?;
        let put = calls(&mock)
            .into_iter()
            .find(|s| s.method == "PUT")
            .ok_or("no put")?;
        assert_eq!(put.target, "/rest/api/3/issue/ENG-1");
        assert_eq!(
            put.json(),
            json!({ "fields": { "priority": { "id": "2" } } })
        );
        let cleared = tracker.set_priority("ENG-1", None, &cancel).await;
        assert!(matches!(cleared,
            Err(IssueError::Invalid(why)) if why.contains("Priority is required")));
        Ok(())
    }

    #[tokio::test]
    async fn counts_post_each_tabs_jql_and_leave_out_a_failed_tab() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target != "/rest/api/3/search/approximate-count" {
                return ok(&json!({}));
            }
            let jql = seen.json()["jql"].as_str().unwrap_or_default().to_owned();
            if jql.contains("currentUser()") {
                (500, "{}".to_owned())
            } else if jql.contains("!= Done") {
                ok(&json!({ "count": 3 }))
            } else if jql.contains("= Done") {
                ok(&json!({ "count": 7 }))
            } else {
                ok(&json!({ "count": 10 }))
            }
        })
        .await?;
        let counts = tracker(&mock)?.counts(&CancellationToken::new()).await?;
        assert_eq!(
            counts,
            IssueCounts {
                open: Some(IssueCount::exact(3)),
                assigned: None,
                closed: Some(IssueCount::exact(7)),
                all: Some(IssueCount::exact(10)),
            }
        );
        let mut jqls: Vec<String> = mock
            .seen()
            .iter()
            .map(|s| s.json()["jql"].as_str().unwrap_or_default().to_owned())
            .collect();
        jqls.sort();
        assert_eq!(
            jqls,
            [
                "project = \"ENG\"",
                "project = \"ENG\" AND statusCategory != Done",
                "project = \"ENG\" AND statusCategory != Done AND assignee = currentUser()",
                "project = \"ENG\" AND statusCategory = Done",
            ]
            .map(str::to_owned)
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_count_times_out_to_none_without_failing_the_rest() -> TestResult {
        // The Done count is held far past the budget (an async wait on its own request task),
        // while every other count answers at once. The budget is generous, so the fast counts
        // never depend on a tight round trip under load.
        let mock = Mock::start_delayed(|seen| {
            let slow = seen.json()["jql"]
                .as_str()
                .is_some_and(|jql| jql.contains("statusCategory = Done"));
            let delay = if slow {
                Duration::from_secs(60)
            } else {
                Duration::ZERO
            };
            let (status, reply) = ok(&json!({ "count": 4 }));
            (status, reply, delay)
        })
        .await?;
        let mut tracker = tracker(&mock)?;
        tracker.count_timeout = Duration::from_secs(1);
        let counts = tracker.counts(&CancellationToken::new()).await?;
        assert_eq!(counts.open, Some(IssueCount::exact(4)));
        assert_eq!(counts.closed, None);
        Ok(())
    }

    #[tokio::test]
    async fn every_page_of_changed_issues_is_read() -> TestResult {
        let mock = Mock::start(|seen| {
            if seen.target == "/rest/api/3/field" {
                return ok(&json!([]));
            }
            // Fewer to a page than asked for, as Jira may send.
            let (numbers, next) = match seen.json()["nextPageToken"].as_str() {
                None => (1..=60, Some("T1")),
                Some("T1") => (61..=119, Some("T2")),
                Some(_) => (120..=130, None),
            };
            let issues: Vec<Value> = numbers
                .map(|number: u64| {
                    let mut issue = node(&format!("ENG-{number}"), ("To Do", "new"));
                    issue["fields"]["created"] = json!(format!(
                        "2026-01-01T{:02}:{:02}:00.000+0100",
                        number / 60,
                        number % 60
                    ));
                    issue["fields"]["creator"] = user_node("acc-1", "Alice");
                    issue["fields"]["reporter"] = user_node("acc-2", "Someone else");
                    issue
                })
                .collect();
            let mut page = json!({ "issues": issues, "isLast": next.is_none() });
            if let Some(next) = next {
                page["nextPageToken"] = json!(next);
            }
            ok(&page)
        })
        .await?;
        let changed = tracker(&mock)?
            .changed_since(1_767_225_600_123, &CancellationToken::new())
            .await?;
        assert!(changed.sees_label_changes);
        let keys: Vec<String> = changed.issues.iter().map(|i| i.key.clone()).collect();
        let want: Vec<String> = (1..=130).map(|n| format!("ENG-{n}")).collect();
        assert_eq!(keys, want);
        let oldest = &changed.issues[0];
        // Who created it, not who it is reported for.
        assert_eq!(
            oldest.opened_by.as_ref().map(|u| u.id.as_str()),
            Some("acc-1")
        );
        assert_eq!(
            oldest.created_at.as_deref().and_then(crate::timestamp_ms),
            crate::timestamp_ms("2025-12-31T23:01:00Z")
        );
        assert_eq!(oldest.labels, vec![IssueLabel::named("bug")]);
        let calls = calls(&mock);
        assert_eq!(calls.len(), 3);
        let asked = calls[0].json();
        assert_eq!(
            asked["jql"],
            "project = \"ENG\" AND statusCategory != Done AND updated >= 1767225600123 \
             ORDER BY created ASC"
        );
        let fields = asked["fields"].as_array().cloned().unwrap_or_default();
        assert!(fields.contains(&json!("creator")) && fields.contains(&json!("created")));
        Ok(())
    }

    #[tokio::test]
    async fn the_signed_in_account_reads_as_an_author_does() -> TestResult {
        let mock = Mock::start(|_| ok(&user_node("acc-1", "Alice"))).await?;
        let me = tracker(&mock)?
            .signed_in_user(&CancellationToken::new())
            .await?;
        assert_eq!(calls(&mock)[0].target, "/rest/api/3/myself");
        let mut issue = node("ENG-1", ("To Do", "new"));
        issue["fields"]["creator"] = user_node("acc-1", "Alice");
        let read = summary("https://x", &issue, &SiteFields::default())?;
        assert_eq!(read.opened_by, Some(me));
        Ok(())
    }
}
