//! GitLab issues through the `glab` CLI, over its REST API (`glab api`), so the JSON is the API's
//! and not a CLI's table. `:fullpath` is `glab`'s placeholder for the checkout's project path; a tracker that knows its
//! project path sends that instead, so the call does not depend on the directory.

use std::ffi::OsString;
use std::path::PathBuf;

use ot_store::domain::{
    Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts,
    IssueCycle, IssueEstimate, IssueFilter, IssueLabel, IssueParent, IssueState, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, IssueUser, LinkedPullRequest,
    LinkedPullRequestState, NewIssue,
};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::cli::{Call, issue_number, parse_json, run};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, add_page, checked_new_issue, comment_body,
    rfc3339,
};

/// The host `glab` talks to when `GITLAB_HOST` is not set.
const DEFAULT_HOST: &str = "gitlab.com";
/// Comments read with an issue.
const NOTES_PER_PAGE: &str = "100";
/// Issues per page of [`GlabTracker::changed_since`]: GitLab's largest.
const CHANGED_PER_PAGE: usize = 100;
/// State and label events, and linked merge requests, read with an issue.
const EVENTS_PER_PAGE: &str = "100";

/// One checkout's GitLab issues, through `glab`.
#[derive(Clone, Debug)]
pub struct GlabTracker {
    /// The `glab` program.
    pub glab: OsString,
    /// The `PATH` `glab` runs with; `None` keeps the daemon's.
    pub path: Option<OsString>,
    /// The checkout `glab` runs in, which names the project.
    pub dir: PathBuf,
    /// A self-hosted GitLab's host (`git.example.com`); `None` for gitlab.com. Passed to `glab`
    /// as `GITLAB_HOST`.
    pub host: Option<String>,
    /// The project's full path (`group/sub/name`). Sent in place of `:fullpath`; `None` leaves
    /// `glab` to read it from the checkout.
    pub project: Option<String>,
}

impl GlabTracker {
    /// A tracker for the project checked out at `dir`. A `host` of gitlab.com, or a blank one,
    /// is the same as none.
    #[must_use]
    pub fn new(dir: PathBuf, host: Option<&str>) -> Self {
        Self {
            glab: "glab".into(),
            path: None,
            dir,
            host: host
                .map(str::trim)
                .filter(|host| !host.is_empty() && !host.eq_ignore_ascii_case(DEFAULT_HOST))
                .map(str::to_owned),
            project: None,
        }
    }

    /// Name the project by its full path so no call depends on the directory. A blank path is
    /// the same as none.
    #[must_use]
    pub fn with_project(mut self, project: &str) -> Self {
        let project = project.trim().trim_matches('/');
        self.project = (!project.is_empty()).then(|| project.to_owned());
        self
    }

    /// Run `glab` with `args`, `stdin` piped when given; its stdout.
    async fn glab(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let url = self
            .host
            .as_deref()
            .filter(|host| !host.eq_ignore_ascii_case(DEFAULT_HOST))
            .map(|host| format!("https://{host}"));
        let encoded = self
            .project
            .as_deref()
            .map(|project| project.replace('/', "%2F"));
        let args: Vec<String> = args
            .iter()
            .map(|arg| match &encoded {
                Some(project) => arg.replace(":fullpath", project),
                None => (*arg).to_owned(),
            })
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let env: Vec<(&str, &str)> = url
            .as_deref()
            .map(|url| ("GITLAB_HOST", url))
            .into_iter()
            .collect();
        run(
            &Call {
                program: &self.glab,
                path: self.path.as_ref(),
                dir: &self.dir,
                args: &args,
                env: &env,
                stdin,
            },
            cancel,
        )
        .await
    }

    pub(super) async fn get_json(
        &self,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        self.glab(&["api", "--method", "GET", endpoint], None, cancel)
            .await
    }

    /// GET `endpoint` with the response's headers, which `glab api --include` prints before the
    /// body: `(headers, body)`.
    pub(super) async fn get_with_headers(
        &self,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<(String, String), IssueError> {
        let out = self
            .glab(
                &["api", "--method", "GET", "--include", endpoint],
                None,
                cancel,
            )
            .await?;
        let (headers, body) = split_headers(&out);
        Ok((headers.to_owned(), body.to_owned()))
    }

    /// GET `endpoint` asking for the byte range `range` (`Range: bytes=-65536`), for a body that
    /// may be long.
    pub(super) async fn glab_range(
        &self,
        endpoint: &str,
        range: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        self.glab(
            &["api", "--method", "GET", endpoint, "-H", range],
            None,
            cancel,
        )
        .await
    }

    /// Send `body` (JSON, on stdin) with `method` to `endpoint`.
    pub(super) async fn send_json(
        &self,
        method: &str,
        endpoint: &str,
        body: &serde_json::Value,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let body = body.to_string();
        self.glab(
            &[
                "api",
                "--method",
                method,
                endpoint,
                "--input",
                "-",
                "-H",
                "Content-Type: application/json",
            ],
            Some(&body),
            cancel,
        )
        .await
    }

    /// The signed-in account's username.
    async fn me(&self, cancel: &CancellationToken) -> Result<String, IssueError> {
        let user: RawUser = parse_json("glab", &self.get_json("user", cancel).await?)?;
        Ok(user.username)
    }

    async fn summary(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let text = self.get_json(&issue_path(number), cancel).await?;
        Ok(parse_issue(&text)?.0)
    }
}

impl IssueTracker for GlabTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::GitLab
    }

    /// Weight as the estimate, iteration as the cycle and epic as the parent (the last two on
    /// Premium, shown only when set), resource events as activity, and exact counts. GitLab
    /// issues have no priority.
    fn capabilities(&self) -> IssueCapabilities {
        IssueCapabilities {
            estimate: true,
            cycle: true,
            parent: true,
            activity: true,
            counts: true,
            ..IssueCapabilities::default()
        }
    }

    /// Open, closed and all from one `issues_statistics` call; assigned from a second, filtered
    /// to the signed-in account.
    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(async move {
            let assigned = async {
                let me = self.me(cancel).await?;
                let endpoint = format!("{STATISTICS}?assignee_username={}", encode(&me));
                self.get_json(&endpoint, cancel).await
            };
            let (every, assigned) = tokio::try_join!(self.get_json(STATISTICS, cancel), assigned)?;
            let every = parse_statistics(&every)?;
            let assigned = parse_statistics(&assigned)?;
            Ok(IssueCounts {
                open: Some(IssueCount::exact(every.opened)),
                assigned: Some(IssueCount::exact(assigned.opened)),
                closed: Some(IssueCount::exact(every.closed)),
                all: Some(IssueCount::exact(every.all)),
            })
        })
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(async move {
            let assignee = match filter.assignee() {
                Some("@me") => Some(self.me(cancel).await?),
                Some(login) => Some(login.to_owned()),
                None => None,
            };
            let endpoint = list_endpoint(filter, assignee.as_deref());
            parse_summaries(&self.get_json(&endpoint, cancel).await?)
        })
    }

    /// Closed issues are asked for too and dropped here: pages are numbered, so an issue closed while
    /// they are read would otherwise move the next one onto a page already read.
    fn changed_since<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(async move {
            let endpoint = format!(
                "projects/:fullpath/issues?state=all&updated_after={}&order_by=created_at&sort=asc\
                 &per_page={CHANGED_PER_PAGE}",
                encode(&rfc3339(since)?)
            );
            let mut issues = Vec::new();
            for page in 1_u32.. {
                let text = self
                    .get_json(&format!("{endpoint}&page={page}"), cancel)
                    .await?;
                let found = parse_summaries(&text)?;
                let last = found.len() < CHANGED_PER_PAGE;
                add_page(&mut issues, found)?;
                if last {
                    break;
                }
            }
            Ok(ChangedIssues::new(issues))
        })
    }

    fn signed_in_user<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(async move { self.me(cancel).await.map(IssueUser::named) })
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let number = issue_number(key)?;
            let path = issue_path(number);
            let notes = format!("{path}/notes?sort=asc&per_page={NOTES_PER_PAGE}");
            let states = format!("{path}/resource_state_events?per_page={EVENTS_PER_PAGE}");
            let labels = format!("{path}/resource_label_events?per_page={EVENTS_PER_PAGE}");
            let closed_by = format!("{path}/closed_by?per_page={EVENTS_PER_PAGE}");
            let related = format!("{path}/related_merge_requests?per_page={EVENTS_PER_PAGE}");
            let (text, notes, states, labels, closed_by, related) = tokio::try_join!(
                self.get_json(&path, cancel),
                self.get_json(&notes, cancel),
                self.get_json(&states, cancel),
                self.get_json(&labels, cancel),
                self.get_json(&closed_by, cancel),
                self.get_json(&related, cancel),
            )?;
            let (summary, body, author) = parse_issue(&text)?;
            let notes: Vec<RawNote> = parse_json("glab", &notes)?;
            let activity = activity(
                author.clone(),
                summary.created_at.clone(),
                parse_json("glab", &states)?,
                parse_json("glab", &labels)?,
                &notes,
            );
            Ok(Issue {
                body,
                reporter: author.clone(),
                author,
                activity,
                comments: comments(notes),
                linked_pull_requests: linked_merge_requests(
                    parse_json("glab", &closed_by)?,
                    parse_json("glab", &related)?,
                ),
                capabilities: self.capabilities(),
                ..Issue::new(summary)
            })
        })
    }

    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move {
            let number = issue_number(key)?;
            let body = comment_body(body)?;
            let text = self
                .send_json(
                    "POST",
                    &format!("{}/notes", issue_path(number)),
                    &json!({ "body": body }),
                    cancel,
                )
                .await?;
            let note: RawNote = parse_json("glab", &text)?;
            Ok(note.into_comment())
        })
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(async move {
            let summary = self.summary(issue_number(key)?, cancel).await?;
            Ok(IssueTransition::forge_transitions(&summary.state))
        })
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            let number = issue_number(key)?;
            let event = match transition {
                "close" | "reopen" => transition,
                other => {
                    return Err(IssueError::Invalid(format!(
                        "GitLab issues can be closed or reopened, not {other:?}"
                    )));
                }
            };
            let current = self.summary(number, cancel).await?;
            if !IssueTransition::forge_transitions(&current.state)
                .iter()
                .any(|available| available.id == event)
            {
                return Err(IssueError::Invalid(format!(
                    "issue {} is {}: it cannot be moved with {event:?}",
                    current.display_key(),
                    current.state.name.to_lowercase()
                )));
            }
            let text = self
                .send_json(
                    "PUT",
                    &issue_path(number),
                    &json!({ "state_event": event }),
                    cancel,
                )
                .await?;
            Ok(parse_issue(&text)?.0)
        })
    }

    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            let issue = checked_new_issue(issue)?;
            let mut body = json!({ "title": issue.title, "description": issue.body });
            if !issue.labels.is_empty() {
                body["labels"] = issue.labels.join(",").into();
            }
            if !issue.assignees.is_empty() {
                let mut ids = Vec::new();
                for username in &issue.assignees {
                    let name = if username == "@me" {
                        self.me(cancel).await?
                    } else {
                        username.clone()
                    };
                    let text = self
                        .get_json(&format!("users?username={}", encode(&name)), cancel)
                        .await?;
                    ids.push(user_id(&text, &name)?);
                }
                body["assignee_ids"] = json!(ids);
            }
            let text = self
                .send_json("POST", "projects/:fullpath/issues", &body, cancel)
                .await?;
            Ok(parse_issue(&text)?.0)
        })
    }
}

/// The project's issue counts: opened, closed and all in one answer.
const STATISTICS: &str = "projects/:fullpath/issues_statistics";

/// `projects/:fullpath/issues/<number>`.
fn issue_path(number: u64) -> String {
    format!("projects/:fullpath/issues/{number}")
}

/// Percent-encode `value` for a query string: everything but unreserved characters.
pub(super) fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A response `--include` printed, as its headers and its body; one with no status line is all
/// body.
fn split_headers(out: &str) -> (&str, &str) {
    if !out.starts_with("HTTP/") {
        return ("", out);
    }
    [out.split_once("\r\n\r\n"), out.split_once("\n\n")]
        .into_iter()
        .flatten()
        .min_by_key(|(headers, _)| headers.len())
        .unwrap_or((out, ""))
}

/// The listing endpoint for `filter`; `assignee` is the resolved username (never `@me`).
fn list_endpoint(filter: &IssueFilter, assignee: Option<&str>) -> String {
    let state = match filter.state {
        IssueStateFilter::Open => "opened",
        IssueStateFilter::Closed => "closed",
        IssueStateFilter::All => "all",
    };
    let mut endpoint = format!(
        "projects/:fullpath/issues?state={state}&per_page={}&order_by=updated_at&sort=desc",
        filter.capped_limit()
    );
    if let Some(assignee) = assignee {
        endpoint.push_str("&assignee_username=");
        endpoint.push_str(&encode(assignee));
    }
    if !filter.labels.is_empty() {
        endpoint.push_str("&labels=");
        endpoint.push_str(&encode(&filter.labels.join(",")));
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        endpoint.push_str("&search=");
        endpoint.push_str(&encode(query));
    }
    endpoint
}

#[derive(Debug, Deserialize)]
struct RawUser {
    username: String,
}

#[derive(Debug, Deserialize)]
struct RawIssue {
    iid: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    assignees: Vec<RawUser>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    web_url: String,
    updated_at: Option<String>,
    description: Option<String>,
    author: Option<RawUser>,
    created_at: Option<String>,
    /// Premium and up; `null` when unset.
    weight: Option<f64>,
    /// Premium and up; `null` when unset.
    iteration: Option<RawIteration>,
    /// Premium and up; `null` when unset.
    epic: Option<RawEpic>,
}

#[derive(Debug, Deserialize)]
struct RawIteration {
    /// `null` for an iteration a cadence made on its own.
    title: Option<String>,
    start_date: Option<String>,
    /// A date (`2026-03-14`), not a time.
    due_date: Option<String>,
}

impl RawIteration {
    /// The cycle: its title, or its dates where it has none, ending at the close of its due day.
    fn cycle(&self) -> IssueCycle {
        let name = match (&self.title, &self.start_date, &self.due_date) {
            (Some(title), _, _) if !title.trim().is_empty() => title.trim().to_owned(),
            (_, Some(start), Some(due)) => format!("{start} \u{2013} {due}"),
            _ => "Iteration".to_owned(),
        };
        IssueCycle {
            name,
            ends_at: self
                .due_date
                .as_deref()
                .filter(|due| due.len() == 10)
                .map(|due| format!("{due}T23:59:59Z")),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawEpic {
    iid: u64,
    #[serde(default)]
    title: String,
    /// The epic's path on the instance (`/groups/g/-/epics/5`), not a full URL.
    #[serde(default)]
    url: String,
}

impl RawEpic {
    /// The parent, keyed `&5` as GitLab references an epic; `issue_url` gives the instance.
    fn parent(&self, issue_url: &str) -> IssueParent {
        let url = if self.url.starts_with('/') {
            format!("{}{}", origin(issue_url), self.url)
        } else {
            self.url.clone()
        };
        IssueParent {
            key: format!("&{}", self.iid),
            title: self.title.clone(),
            url,
        }
    }
}

/// `https://host` of `url`, or nothing when it has no scheme.
fn origin(url: &str) -> &str {
    let Some(scheme) = url.find("://") else {
        return "";
    };
    let rest = scheme + 3;
    url[rest..]
        .find('/')
        .map_or(url, |slash| &url[..rest + slash])
}

/// A state change from `resource_state_events`.
#[derive(Debug, Deserialize)]
struct RawStateEvent {
    #[serde(default)]
    state: String,
    user: Option<RawUser>,
    created_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawLabelRef {
    name: String,
}

/// A label added or removed, from `resource_label_events`.
#[derive(Debug, Deserialize)]
struct RawLabelEvent {
    #[serde(default)]
    action: String,
    /// `null` once the label is deleted.
    label: Option<RawLabelRef>,
    user: Option<RawUser>,
    created_at: Option<String>,
}

/// A merge request from `closed_by` or `related_merge_requests`.
#[derive(Debug, Deserialize)]
struct RawMergeRequest {
    iid: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    web_url: String,
    merged_at: Option<String>,
}

impl RawMergeRequest {
    fn into_linked(self) -> LinkedPullRequest {
        let state = if self.state == "merged" || self.merged_at.is_some() {
            LinkedPullRequestState::Merged
        } else if self.state == "closed" {
            LinkedPullRequestState::Closed
        } else {
            LinkedPullRequestState::Open
        };
        LinkedPullRequest {
            number: self.iid.to_string(),
            title: self.title,
            url: self.web_url,
            state,
        }
    }
}

/// The merge requests that close the issue, then the other related ones, each once.
fn linked_merge_requests(
    closed_by: Vec<RawMergeRequest>,
    related: Vec<RawMergeRequest>,
) -> Vec<LinkedPullRequest> {
    let mut linked: Vec<LinkedPullRequest> = Vec::new();
    for request in closed_by.into_iter().chain(related) {
        let request = request.into_linked();
        if !linked.iter().any(|seen| seen.number == request.number) {
            linked.push(request);
        }
    }
    linked
}

/// `issues_statistics`' counts.
#[derive(Debug, Deserialize)]
struct RawCounts {
    #[serde(default)]
    all: u64,
    #[serde(default)]
    closed: u64,
    #[serde(default)]
    opened: u64,
}

fn parse_statistics(text: &str) -> Result<RawCounts, IssueError> {
    #[derive(Deserialize)]
    struct Statistics {
        statistics: Counts,
    }
    #[derive(Deserialize)]
    struct Counts {
        counts: RawCounts,
    }
    let statistics: Statistics = parse_json("glab", text)?;
    Ok(statistics.statistics.counts)
}

/// The issue's history, oldest first: its opening, then state and label events and the
/// assignee changes GitLab records only as system notes.
fn activity(
    author: Option<String>,
    created_at: Option<String>,
    states: Vec<RawStateEvent>,
    labels: Vec<RawLabelEvent>,
    notes: &[RawNote],
) -> Vec<IssueActivity> {
    let username = |user: Option<RawUser>| user.map(|user| user.username);
    let mut events: Vec<IssueActivity> = Vec::new();
    for event in states {
        let change = match event.state.as_str() {
            "closed" => IssueChange::StateChanged {
                from: Some("open".to_owned()),
                to: "closed".to_owned(),
            },
            "reopened" | "opened" => IssueChange::StateChanged {
                from: Some("closed".to_owned()),
                to: "open".to_owned(),
            },
            _ => continue,
        };
        events.push(IssueActivity {
            actor: username(event.user),
            at: event.created_at,
            change,
        });
    }
    for event in labels {
        let Some(label) = event.label.map(|label| label.name) else {
            continue;
        };
        let change = match event.action.as_str() {
            "add" => IssueChange::LabelAdded { label },
            "remove" => IssueChange::LabelRemoved { label },
            _ => continue,
        };
        events.push(IssueActivity {
            actor: username(event.user),
            at: event.created_at,
            change,
        });
    }
    for note in notes.iter().filter(|note| note.system) {
        for change in assignee_changes(&note.body) {
            events.push(IssueActivity {
                actor: note.author.as_ref().map(|author| author.username.clone()),
                at: note.created_at.clone(),
                change,
            });
        }
    }
    // GitLab writes every time the same way, so the text sorts in time order; the sort is
    // stable, so events at the same instant keep the order above.
    events.sort_by(|a, b| a.at.cmp(&b.at));
    let mut activity = vec![IssueActivity {
        actor: author,
        at: created_at,
        change: IssueChange::Opened,
    }];
    activity.extend(events);
    activity
}

/// The assignee changes in a system note: "assigned to @a", "unassigned @b", "assigned to @a,
/// @b, and @c and unassigned @d". Any other note gives none.
fn assignee_changes(body: &str) -> Vec<IssueChange> {
    let mut adding = None;
    let mut changes = Vec::new();
    let mut words = body.split_whitespace().peekable();
    while let Some(word) = words.next() {
        match word {
            "assigned" if words.peek() == Some(&"to") => {
                words.next();
                adding = Some(true);
            }
            "unassigned" => adding = Some(false),
            "and" => {}
            _ => match (word.strip_prefix('@'), adding) {
                (Some(name), Some(add)) => {
                    let assignee = name.trim_end_matches(',').to_owned();
                    if assignee.is_empty() {
                        continue;
                    }
                    changes.push(if add {
                        IssueChange::AssigneeAdded { assignee }
                    } else {
                        IssueChange::AssigneeRemoved { assignee }
                    });
                }
                // Anything else is not an assignee note, or not one this reads.
                _ => return Vec::new(),
            },
        }
    }
    changes
}

#[derive(Debug, Deserialize)]
struct RawNote {
    #[serde(default)]
    body: String,
    #[serde(default)]
    system: bool,
    author: Option<RawUser>,
    created_at: Option<String>,
}

impl RawNote {
    fn into_comment(self) -> IssueComment {
        IssueComment {
            author: self.author.map(|author| author.username),
            body: self.body,
            created_at: self.created_at,
            ..IssueComment::default()
        }
    }
}

impl RawIssue {
    fn summary(&self) -> IssueSummary {
        IssueSummary {
            tracker: IssueTrackerKind::GitLab,
            key: self.iid.to_string(),
            title: self.title.clone(),
            state: if self.state == "closed" {
                IssueState::closed()
            } else {
                IssueState::open()
            },
            assignees: self
                .assignees
                .iter()
                .map(|user| IssueUser::named(user.username.clone()))
                .collect(),
            labels: self.labels.iter().cloned().map(IssueLabel::named).collect(),
            url: self.web_url.clone(),
            updated_at: self.updated_at.clone(),
            created_at: self.created_at.clone(),
            opened_by: self
                .author
                .as_ref()
                .map(|author| IssueUser::named(author.username.clone())),
            priority: None,
            project: None,
            cycle: self.iteration.as_ref().map(RawIteration::cycle),
            estimate: self.weight.map(|value| IssueEstimate {
                value,
                unit: Some("points".to_owned()),
            }),
            parent: self.epic.as_ref().map(|epic| epic.parent(&self.web_url)),
        }
    }
}

/// The issues in a listing's JSON.
fn parse_summaries(text: &str) -> Result<Vec<IssueSummary>, IssueError> {
    let raw: Vec<RawIssue> = parse_json("glab", text)?;
    Ok(raw.iter().map(RawIssue::summary).collect())
}

/// One issue's JSON: its summary, body and author.
fn parse_issue(text: &str) -> Result<(IssueSummary, String, Option<String>), IssueError> {
    let raw: RawIssue = parse_json("glab", text)?;
    Ok((
        raw.summary(),
        raw.description.clone().unwrap_or_default(),
        raw.author.map(|author| author.username),
    ))
}

/// An issue's notes as comments, dropping the system ones ("changed the description").
fn comments(notes: Vec<RawNote>) -> Vec<IssueComment> {
    notes
        .into_iter()
        .filter(|note| !note.system)
        .map(RawNote::into_comment)
        .collect()
}

/// The id of `username` in a `users?username=` answer.
fn user_id(text: &str, username: &str) -> Result<u64, IssueError> {
    #[derive(Deserialize)]
    struct Found {
        id: u64,
        username: String,
    }
    let found: Vec<Found> = parse_json("glab", text)?;
    found
        .iter()
        .find(|user| user.username.eq_ignore_ascii_case(username))
        .map(|user| user.id)
        .ok_or_else(|| IssueError::Invalid(format!("no GitLab user named {username:?}")))
}

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ISSUE: &str = r#"{"iid":7,"title":"Crash on launch","state":"opened",
        "assignees":[{"username":"alice"}],"labels":["bug","ui"],
        "web_url":"https://gitlab.com/g/p/-/issues/7","updated_at":"2026-01-02T00:00:00Z",
        "description":"It crashes.","author":{"username":"bob"},"created_at":"2026-01-01T00:00:00Z"}"#;
    const CLOSED: &str = r#"{"iid":7,"title":"Crash on launch","state":"closed","assignees":[],
        "labels":[],"web_url":"https://gitlab.com/g/p/-/issues/7","updated_at":"2026-01-03T00:00:00Z"}"#;
    const NOTES: &str = r#"[
        {"body":"changed the description","system":true,"author":{"username":"bob"},"created_at":"x"},
        {"body":"Looking.","system":false,"author":{"username":"alice"},"created_at":"2026-01-02T00:00:00Z"}]"#;

    fn tracker(bin: &Bin, script: &str) -> Result<GlabTracker, std::io::Error> {
        let mut tracker = GlabTracker::new(bin.path().to_path_buf(), None);
        tracker.glab = bin.stub("glab", script)?.into_os_string();
        Ok(tracker)
    }

    #[tokio::test]
    async fn a_named_project_replaces_the_checkouts_fullpath() -> TestResult {
        let bin = Bin::new()?;
        let glab = tracker(&bin, "echo '[]'")?.with_project("group/sub/app");
        glab.list(&IssueFilter::default(), &CancellationToken::new())
            .await?;
        let calls = bin.calls("glab");
        assert_eq!(calls.len(), 1);
        assert!(calls[0][3].starts_with("projects/group%2Fsub%2Fapp/issues?"));
        assert!(calls[0].iter().all(|arg| !arg.contains(":fullpath")));
        Ok(())
    }

    #[test]
    fn the_encoder_keeps_unreserved_and_escapes_the_rest() {
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(encode("a b&c=d,e/é"), "a%20b%26c%3Dd%2Ce%2F%C3%A9");
    }

    #[test]
    fn a_listing_parses() -> TestResult {
        let issues = parse_summaries(&format!("[{ISSUE},{CLOSED}]"))?;
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].key, "7");
        assert_eq!(issues[0].state, IssueState::open());
        assert_eq!(issues[0].assignees, vec![IssueUser::named("alice")]);
        assert_eq!(
            issues[0].labels,
            vec![IssueLabel::named("bug"), IssueLabel::named("ui")]
        );
        assert_eq!(issues[1].state, IssueState::closed());
        assert!(parse_summaries("nope").is_err());
        Ok(())
    }

    #[test]
    fn an_issue_parses_with_body_and_author() -> TestResult {
        let (summary, body, author) = parse_issue(ISSUE)?;
        assert_eq!(summary.title, "Crash on launch");
        assert_eq!(body, "It crashes.");
        assert_eq!(author.as_deref(), Some("bob"));
        assert_eq!(summary.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        let (_, body, author) = parse_issue(CLOSED)?;
        assert!(body.is_empty() && author.is_none());
        Ok(())
    }

    #[test]
    fn system_notes_are_dropped() -> TestResult {
        let comments = comments(parse_json("glab", NOTES)?);
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].body, "Looking.");
        assert_eq!(comments[0].author.as_deref(), Some("alice"));
        Ok(())
    }

    #[test]
    fn the_listing_endpoint_carries_every_filter() {
        let filter = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("al ice".to_owned()),
            labels: vec!["bug".to_owned(), "needs triage".to_owned()],
            query: " crash & burn ".to_owned(),
            limit: 500,
            ..IssueFilter::default()
        };
        assert_eq!(
            list_endpoint(&filter, filter.assignee()),
            "projects/:fullpath/issues?state=all&per_page=100&order_by=updated_at&sort=desc\
             &assignee_username=al%20ice&labels=bug%2Cneeds%20triage&search=crash%20%26%20burn"
        );
        assert_eq!(
            list_endpoint(&IssueFilter::default(), None),
            "projects/:fullpath/issues?state=opened&per_page=50&order_by=updated_at&sort=desc"
        );
    }

    #[tokio::test]
    async fn listing_asks_glab_with_every_filter() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            r#"case "$*" in *" user"*) echo '{"username":"me"}';; *) echo '[]';; esac"#,
        )?;
        let filter = IssueFilter {
            state: IssueStateFilter::Closed,
            assignee: Some("@me".to_owned()),
            labels: vec!["bug".to_owned(), "ui".to_owned()],
            query: "crash".to_owned(),
            limit: 10,
            ..IssueFilter::default()
        };
        assert!(
            tracker
                .list(&filter, &CancellationToken::new())
                .await?
                .is_empty()
        );
        let calls = bin.calls("glab");
        assert_eq!(calls[0], vec!["api", "--method", "GET", "user"]);
        assert_eq!(
            calls[1],
            vec![
                "api",
                "--method",
                "GET",
                "projects/:fullpath/issues?state=closed&per_page=10&order_by=updated_at\
                 &sort=desc&assignee_username=me&labels=bug%2Cui&search=crash"
            ]
        );
        Ok(())
    }

    const PREMIUM: &str = r#"{"iid":8,"title":"Sync","state":"opened","assignees":[],"labels":[],
        "web_url":"https://git.example.com/g/p/-/issues/8","weight":3,
        "iteration":{"id":90,"iid":4,"title":"Sprint 4","start_date":"2026-03-08","due_date":"2026-03-14"},
        "epic":{"id":42,"iid":5,"title":"Offline mode","url":"/groups/g/-/epics/5","group_id":8}}"#;
    const ASSIGNEE_NOTES: &str = r#"[
        {"body":"assigned to @alice","system":true,"author":{"username":"bob"},"created_at":"2026-01-01T02:00:00.000Z"},
        {"body":"changed the description","system":true,"author":{"username":"bob"},"created_at":"2026-01-01T03:00:00.000Z"},
        {"body":"Looking.","system":false,"author":{"username":"alice"},"created_at":"2026-01-02T00:00:00.000Z"}]"#;
    const STATE_EVENTS: &str = r#"[
        {"id":1,"user":{"username":"alice"},"created_at":"2026-01-03T00:00:00.000Z","state":"closed"},
        {"id":2,"user":{"username":"bob"},"created_at":"2026-01-04T00:00:00.000Z","state":"reopened"}]"#;
    const LABEL_EVENTS: &str = r#"[
        {"id":1,"user":{"username":"bob"},"created_at":"2026-01-01T01:00:00.000Z","action":"add",
         "label":{"id":73,"name":"bug","description":""}},
        {"id":2,"user":{"username":"bob"},"created_at":"2026-01-01T04:00:00.000Z","action":"remove","label":null}]"#;
    const CLOSED_BY: &str = r#"[{"iid":12,"title":"Fix crash","state":"merged",
        "web_url":"https://gitlab.com/g/p/-/merge_requests/12","merged_at":"2026-01-03T00:00:00Z"}]"#;
    const RELATED: &str = r#"[
        {"iid":12,"title":"Fix crash","state":"merged","web_url":"https://gitlab.com/g/p/-/merge_requests/12"},
        {"iid":13,"title":"Try again","state":"closed","web_url":"https://gitlab.com/g/p/-/merge_requests/13"},
        {"iid":14,"title":"Guard","state":"opened","web_url":"https://gitlab.com/g/p/-/merge_requests/14"}]"#;

    /// A shell `case` arm answering `pattern` with `json`.
    fn arm(pattern: &str, json: &str) -> String {
        format!("*{pattern}*) echo '{}';; ", json.replace('\n', " "))
    }

    #[test]
    fn premium_fields_fill_estimate_cycle_and_parent() -> TestResult {
        let (summary, ..) = parse_issue(PREMIUM)?;
        assert_eq!(
            summary.estimate,
            Some(IssueEstimate {
                value: 3.0,
                unit: Some("points".to_owned())
            })
        );
        assert_eq!(
            summary.cycle,
            Some(IssueCycle {
                name: "Sprint 4".to_owned(),
                ends_at: Some("2026-03-14T23:59:59Z".to_owned())
            })
        );
        assert_eq!(
            summary.parent,
            Some(IssueParent {
                key: "&5".to_owned(),
                title: "Offline mode".to_owned(),
                url: "https://git.example.com/groups/g/-/epics/5".to_owned()
            })
        );
        assert_eq!(summary.priority, None);
        // Without Premium, or with nothing set, they stay empty.
        let (summary, ..) = parse_issue(ISSUE)?;
        assert!(summary.estimate.is_none() && summary.cycle.is_none() && summary.parent.is_none());
        Ok(())
    }

    #[test]
    fn an_untitled_iteration_is_named_by_its_dates() {
        let iteration = RawIteration {
            title: None,
            start_date: Some("2026-03-08".to_owned()),
            due_date: Some("2026-03-14".to_owned()),
        };
        assert_eq!(iteration.cycle().name, "2026-03-08 \u{2013} 2026-03-14");
        assert_eq!(
            origin("https://gitlab.com/g/p/-/issues/7"),
            "https://gitlab.com"
        );
        assert_eq!(origin("nope"), "");
    }

    #[test]
    fn assignee_notes_are_read_and_other_notes_are_not() {
        let added = |name: &str| IssueChange::AssigneeAdded {
            assignee: name.to_owned(),
        };
        let removed = |name: &str| IssueChange::AssigneeRemoved {
            assignee: name.to_owned(),
        };
        assert_eq!(assignee_changes("assigned to @alice"), vec![added("alice")]);
        assert_eq!(assignee_changes("unassigned @bob"), vec![removed("bob")]);
        assert_eq!(
            assignee_changes("assigned to @a, @b, and @c and unassigned @d"),
            vec![added("a"), added("b"), added("c"), removed("d")]
        );
        assert!(assignee_changes("removed assignee").is_empty());
        assert!(assignee_changes("changed the description").is_empty());
        assert!(assignee_changes("mentioned in merge request !12").is_empty());
    }

    #[tokio::test]
    async fn getting_reads_the_issue_its_notes_events_and_merge_requests() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$*\" in {}{}{}{}{}*) echo '{}';; esac",
            arm("notes", ASSIGNEE_NOTES),
            arm("resource_state_events", STATE_EVENTS),
            arm("resource_label_events", LABEL_EVENTS),
            arm("closed_by", CLOSED_BY),
            arm("related_merge_requests", RELATED),
            ISSUE.replace('\n', " ")
        );
        let tracker = tracker(&bin, &script)?;
        let issue = tracker.get("#7", &CancellationToken::new()).await?;
        assert_eq!(issue.body, "It crashes.");
        assert_eq!(issue.author.as_deref(), Some("bob"));
        assert_eq!(issue.reporter.as_deref(), Some("bob"));
        assert_eq!(issue.capabilities, tracker.capabilities());
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].body, "Looking.");

        let at = |actor: &str, at: &str, change: IssueChange| IssueActivity {
            actor: Some(actor.to_owned()),
            at: Some(at.to_owned()),
            change,
        };
        assert_eq!(
            issue.activity,
            vec![
                at("bob", "2026-01-01T00:00:00Z", IssueChange::Opened),
                at(
                    "bob",
                    "2026-01-01T01:00:00.000Z",
                    IssueChange::LabelAdded {
                        label: "bug".to_owned()
                    }
                ),
                at(
                    "bob",
                    "2026-01-01T02:00:00.000Z",
                    IssueChange::AssigneeAdded {
                        assignee: "alice".to_owned()
                    }
                ),
                at(
                    "alice",
                    "2026-01-03T00:00:00.000Z",
                    IssueChange::StateChanged {
                        from: Some("open".to_owned()),
                        to: "closed".to_owned()
                    }
                ),
                at(
                    "bob",
                    "2026-01-04T00:00:00.000Z",
                    IssueChange::StateChanged {
                        from: Some("closed".to_owned()),
                        to: "open".to_owned()
                    }
                ),
            ]
        );
        let linked: Vec<(&str, LinkedPullRequestState)> = issue
            .linked_pull_requests
            .iter()
            .map(|request| (request.number.as_str(), request.state))
            .collect();
        assert_eq!(
            linked,
            vec![
                ("12", LinkedPullRequestState::Merged),
                ("13", LinkedPullRequestState::Closed),
                ("14", LinkedPullRequestState::Open)
            ]
        );
        assert_eq!(
            issue.linked_pull_requests[0].url,
            "https://gitlab.com/g/p/-/merge_requests/12"
        );

        // The six reads run at once, so they are compared in sorted order.
        let mut calls = bin.calls("glab");
        calls.sort();
        let get = |endpoint: &str| -> Vec<String> {
            ["api", "--method", "GET", endpoint]
                .map(str::to_owned)
                .to_vec()
        };
        assert_eq!(
            calls,
            vec![
                get("projects/:fullpath/issues/7"),
                get("projects/:fullpath/issues/7/closed_by?per_page=100"),
                get("projects/:fullpath/issues/7/notes?sort=asc&per_page=100"),
                get("projects/:fullpath/issues/7/related_merge_requests?per_page=100"),
                get("projects/:fullpath/issues/7/resource_label_events?per_page=100"),
                get("projects/:fullpath/issues/7/resource_state_events?per_page=100"),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn counts_are_exact_from_two_statistics_calls() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            r#"case "$*" in
                *" user") echo '{"username":"me"}';;
                *assignee_username=me*) echo '{"statistics":{"counts":{"all":4,"closed":1,"opened":3}}}';;
                *) echo '{"statistics":{"counts":{"all":20,"closed":5,"opened":15}}}';;
            esac"#,
        )?;
        assert!(tracker.capabilities().counts);
        let counts = tracker.counts(&CancellationToken::new()).await?;
        assert_eq!(
            counts,
            IssueCounts {
                open: Some(IssueCount::exact(15)),
                assigned: Some(IssueCount::exact(3)),
                closed: Some(IssueCount::exact(5)),
                all: Some(IssueCount::exact(20)),
            }
        );
        let mut calls = bin.calls("glab");
        calls.sort();
        let get = |endpoint: &str| -> Vec<String> {
            ["api", "--method", "GET", endpoint]
                .map(str::to_owned)
                .to_vec()
        };
        assert_eq!(
            calls,
            vec![
                get("projects/:fullpath/issues_statistics"),
                get("projects/:fullpath/issues_statistics?assignee_username=me"),
                get("user"),
            ]
        );
        Ok(())
    }

    #[test]
    fn capabilities_are_on_for_what_gitlab_has() {
        let caps = GlabTracker::new(PathBuf::from("/tmp"), None).capabilities();
        assert!(caps.estimate && caps.cycle && caps.parent && caps.activity && caps.counts);
        assert!(!caps.priority && !caps.set_priority && !caps.project);
    }

    #[tokio::test]
    async fn a_comment_goes_on_stdin_not_in_argv() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            r#"echo '{"body":"hi there","system":false,"author":{"username":"me"},"created_at":"t"}'"#,
        )?;
        let comment = tracker
            .comment("7", " hi \"there\" ", &CancellationToken::new())
            .await?;
        assert_eq!(comment.author.as_deref(), Some("me"));
        let calls = bin.calls("glab");
        assert_eq!(
            calls[0],
            vec![
                "api",
                "--method",
                "POST",
                "projects/:fullpath/issues/7/notes",
                "--input",
                "-",
                "-H",
                "Content-Type: application/json"
            ]
        );
        assert!(calls[0].iter().all(|arg| !arg.contains("there")));
        let sent: serde_json::Value = serde_json::from_str(&bin.stdin("glab"))?;
        assert_eq!(sent, json!({ "body": "hi \"there\"" }));
        assert!(matches!(
            tracker.comment("7", "  ", &CancellationToken::new()).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn closing_puts_a_state_event() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            &format!(
                "case \"$*\" in *PUT*) echo '{}';; *) echo '{}';; esac",
                CLOSED.replace('\n', " "),
                ISSUE.replace('\n', " ")
            ),
        )?;
        let cancel = CancellationToken::new();
        assert_eq!(
            tracker.transitions("7", &cancel).await?,
            vec![IssueTransition::close()]
        );
        let summary = tracker.transition("7", "close", &cancel).await?;
        assert_eq!(summary.state, IssueState::closed());
        let calls = bin.calls("glab");
        assert_eq!(
            calls[2][..5],
            [
                "api",
                "--method",
                "PUT",
                "projects/:fullpath/issues/7",
                "--input"
            ]
        );
        let sent: serde_json::Value = serde_json::from_str(&bin.stdin("glab"))?;
        assert_eq!(sent, json!({ "state_event": "close" }));
        Ok(())
    }

    #[tokio::test]
    async fn an_invalid_transition_is_refused() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin, &format!("echo '{}'", ISSUE.replace('\n', " ")))?;
        let cancel = CancellationToken::new();
        // An unknown move is refused before glab runs at all.
        assert!(matches!(
            tracker.transition("7", "archive", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(bin.calls("glab").is_empty());
        // Reopening an open issue is refused, and nothing is sent.
        assert!(matches!(
            tracker.transition("7", "reopen", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(bin.stdin("glab").is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn creating_resolves_assignees_and_sends_labels() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            &format!(
                "case \"$*\" in *users*) echo '[{{\"id\":42,\"username\":\"alice\"}}]';; *) echo '{}';; esac",
                ISSUE.replace('\n', " ")
            ),
        )?;
        let created = tracker
            .create(
                &NewIssue {
                    title: " Crash ".to_owned(),
                    body: "It crashes.".to_owned(),
                    labels: vec!["bug".to_owned(), "ui".to_owned()],
                    assignees: vec!["alice".to_owned()],
                },
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(created.key, "7");
        let calls = bin.calls("glab");
        assert_eq!(
            calls[0],
            vec!["api", "--method", "GET", "users?username=alice"]
        );
        assert_eq!(
            calls[1][..4],
            ["api", "--method", "POST", "projects/:fullpath/issues"]
        );
        let sent: serde_json::Value = serde_json::from_str(&bin.stdin("glab"))?;
        assert_eq!(
            sent,
            json!({
                "title": "Crash",
                "description": "It crashes.",
                "labels": "bug,ui",
                "assignee_ids": [42]
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_assignee_is_invalid() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin, "echo '[]'")?;
        let result = tracker
            .create(
                &NewIssue {
                    title: "x".to_owned(),
                    assignees: vec!["ghost".to_owned()],
                    ..NewIssue::default()
                },
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(result, Err(IssueError::Invalid(_))));
        assert_eq!(bin.calls("glab").len(), 1);
        Ok(())
    }

    #[test]
    fn a_self_hosted_host_is_kept_and_gitlab_com_is_not() {
        let dir = PathBuf::from("/tmp");
        assert_eq!(
            GlabTracker::new(dir.clone(), Some("git.example.com"))
                .host
                .as_deref(),
            Some("git.example.com")
        );
        assert_eq!(GlabTracker::new(dir.clone(), Some("GitLab.com")).host, None);
        assert_eq!(GlabTracker::new(dir, None).host, None);
    }

    #[tokio::test]
    async fn every_page_of_changed_issues_is_read_and_closed_ones_dropped() -> TestResult {
        let bin = Bin::new()?;
        let issue = |iid: u64, state: &str| {
            json!({ "iid": iid, "title": "Crash", "state": state, "assignees": [],
                "labels": ["bug"], "web_url": format!("https://gitlab.com/g/p/-/issues/{iid}"),
                "author": { "id": 5, "username": "alice", "name": "Alice" },
                "created_at": format!("2026-01-01T{:02}:{:02}:00.000Z", iid / 60, iid % 60),
                "updated_at": "2026-02-01T00:00:00.000Z" })
        };
        let first: Vec<_> = (1..=100).map(|n| issue(n, "opened")).collect();
        // The first page's last issue comes again, as when a page shifts.
        let second: Vec<_> = (100..=120)
            .map(|n| issue(n, if n == 110 { "closed" } else { "opened" }))
            .collect();
        let glab = tracker(
            &bin,
            &format!(
                "case \"$*\" in\n{}{}esac",
                arm("*'&page=1'", &json!(first).to_string()),
                arm("*'&page=2'", &json!(second).to_string()),
            ),
        )?;
        let changed = glab
            .changed_since(1_767_225_600_000, &CancellationToken::new())
            .await?;
        assert!(changed.sees_label_changes);
        let keys: Vec<String> = changed.issues.iter().map(|i| i.key.clone()).collect();
        let want: Vec<String> = (1..=120)
            .filter(|n| *n != 110)
            .map(|n| n.to_string())
            .collect();
        assert_eq!(keys, want);
        let oldest = &changed.issues[0];
        assert_eq!(oldest.opened_by, Some(IssueUser::named("alice")));
        assert_eq!(
            oldest.created_at.as_deref(),
            Some("2026-01-01T00:01:00.000Z")
        );
        assert_eq!(oldest.labels, vec![IssueLabel::named("bug")]);
        let calls = bin.calls("glab");
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0][3],
            "projects/:fullpath/issues?state=all&updated_after=2026-01-01T00%3A00%3A00Z\
             &order_by=created_at&sort=asc&per_page=100&page=1"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_signed_in_account_reads_as_an_author_does() -> TestResult {
        let bin = Bin::new()?;
        let glab = tracker(&bin, r#"echo '{"id":9,"username":"bob","name":"Bob"}'"#)?;
        let me = glab.signed_in_user(&CancellationToken::new()).await?;
        assert_eq!(parse_issue(ISSUE)?.0.opened_by, Some(me));
        Ok(())
    }
}
