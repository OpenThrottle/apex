//! Forgejo and Gitea issues through the `tea` CLI.
//!
//! Every call is `tea api`: a raw, authenticated REST call against the login's instance that
//! prints the JSON response, so nothing here parses a table. The host always comes from the
//! repository's remote, never from `tea`'s default login: the login is the one in
//! `tea login list --output json` whose URL names that host. Request bodies are JSON written to
//! `tea`'s stdin (`--data @-`), never an argument, so a comment or an issue body can neither be
//! seen in a process list nor be read as a flag.

use std::ffi::OsString;
use std::path::PathBuf;

use ot_store::domain::{
    Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts,
    IssueFilter, IssueLabel, IssueState, IssueStateFilter, IssueSummary, IssueTrackerKind,
    IssueTransition, IssueUser, LinkedPullRequest, LinkedPullRequestState, NewIssue,
    normalize_remote_url,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::cli::{self, Call, issue_number, parse_json};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, add_page, checked_new_issue, comment_body,
    rfc3339,
};

/// Timeline events asked for per page: Gitea's and Forgejo's default cap on a page.
const TIMELINE_LIMIT: usize = 50;
/// Issues asked for per page of [`ForgejoTracker::changed_since`]: the default cap on a page, which
/// a server may set lower.
const CHANGED_LIMIT: usize = 50;
/// The most timeline pages read for one issue, so a very long history stops at 500 events.
const TIMELINE_PAGES: usize = 10;

/// One Forgejo or Gitea repository's issues, through `tea api`.
#[derive(Clone, Debug)]
pub struct ForgejoTracker {
    /// `tea`'s executable: a name looked up on [`Self::path`], or a path.
    pub tea: OsString,
    /// The `PATH` `tea` runs with; `None` keeps the daemon's.
    pub path: Option<OsString>,
    /// A folder to run `tea` in (the repository's checkout).
    pub dir: PathBuf,
    /// The instance's host (`codeberg.org`, `git.example.com`), from the remote.
    pub host: String,
    /// The repository's owner, a user or an organization.
    pub owner: String,
    /// The repository's name.
    pub repo: String,
}

impl ForgejoTracker {
    /// The tracker for the repository `remote_url` names, with `tea` on the user's `PATH`.
    /// `None` when the URL is not a `host/owner/repo` remote.
    #[must_use]
    pub fn for_remote(dir: PathBuf, remote_url: &str) -> Option<Self> {
        let normalized = normalize_remote_url(remote_url)?;
        let rest = normalized.strip_prefix("https://")?;
        let (host, path) = rest.split_once('/')?;
        let mut parts = path.split('/');
        let (owner, repo) = (parts.next()?, parts.next()?);
        if parts.next().is_some() || host.is_empty() || owner.is_empty() || repo.is_empty() {
            return None;
        }
        Some(Self {
            tea: "tea".into(),
            path: Some(default_path()),
            dir,
            host: host.to_owned(),
            owner: owner.to_owned(),
            repo: repo.to_owned(),
        })
    }

    /// `/repos/{owner}/{repo}`, percent-encoded.
    pub(super) fn repo_path(&self) -> String {
        format!("/repos/{}/{}", encode(&self.owner), encode(&self.repo))
    }

    fn call<'a>(&'a self, args: &'a [&'a str], stdin: Option<&'a str>) -> Call<'a> {
        Call {
            program: &self.tea,
            path: self.path.as_ref(),
            dir: &self.dir,
            args,
            env: &[],
            stdin,
        }
    }

    pub(super) async fn tea(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        cli::run(&self.call(args, stdin), cancel).await
    }

    /// The name of the `tea` login for this host (`tea login list --output json`).
    pub(super) async fn login(&self, cancel: &CancellationToken) -> Result<String, IssueError> {
        let json = self
            .tea(&["login", "list", "--output", "json"], None, cancel)
            .await?;
        let logins: Value = parse_json("tea", &json)?;
        find_login(&logins, &self.host).ok_or_else(|| {
            IssueError::Unavailable(format!(
                "tea has no login for {}: run `tea login add`",
                self.host
            ))
        })
    }

    /// One `tea api` call on `login`; the JSON it prints (`Null` for an empty answer). A body
    /// goes on stdin.
    pub(super) async fn api(
        &self,
        login: &str,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let mut args = vec!["api", "--login", login];
        if method != "GET" {
            args.extend(["--method", method]);
        }
        let body = body.map(Value::to_string);
        if body.is_some() {
            args.extend(["--data", "@-"]);
        }
        args.push(endpoint);
        let out = self.tea(&args, body.as_deref(), cancel).await?;
        if out.trim().is_empty() {
            return Ok(Value::Null);
        }
        parse_json("tea api", &out)
    }

    /// GET `endpoint` with the count its `X-Total-Count` header gives, when the server sent one.
    pub(super) async fn get_with_total(
        &self,
        login: &str,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<(Value, Option<u64>), IssueError> {
        let args = ["api", "--login", login, "--include", endpoint];
        let (out, headers) = cli::run_with_stderr(&self.call(&args, None), cancel).await?;
        Ok((parse_json("tea api", &out)?, total_count(&headers)))
    }

    /// `api`, with a not-found answer reported as issue `key`.
    async fn api_issue(
        &self,
        login: &str,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        self.api(login, method, endpoint, body, cancel)
            .await
            .map_err(|err| match err {
                IssueError::NotFound(_) => IssueError::NotFound(key.to_owned()),
                other => other,
            })
    }

    /// How many issues the list query `query` matches: the `X-Total-Count` header of a one-issue
    /// page, which `tea api --include` writes to stderr. `None` when the server sent no count.
    async fn count(
        &self,
        login: &str,
        query: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<IssueCount>, IssueError> {
        let endpoint = format!("{}/issues?type=issues&{query}&limit=1", self.repo_path());
        let args = ["api", "--login", login, "--include", &endpoint];
        let (_, headers) = cli::run_with_stderr(&self.call(&args, None), cancel).await?;
        Ok(total_count(&headers).map(IssueCount::exact))
    }

    /// Open, closed and assigned from three one-issue pages' total counts; all is open plus
    /// closed.
    async fn do_counts(&self, cancel: &CancellationToken) -> Result<IssueCounts, IssueError> {
        let login = self.login(cancel).await?;
        let assigned = async {
            let me = self.me(&login, cancel).await?;
            let query = format!("state=open&assigned_by={}", encode(&me));
            self.count(&login, &query, cancel).await
        };
        let (open, closed, assigned) = tokio::try_join!(
            self.count(&login, "state=open", cancel),
            self.count(&login, "state=closed", cancel),
            assigned,
        )?;
        let all = open
            .zip(closed)
            .map(|(open, closed)| IssueCount::exact(open.count + closed.count));
        Ok(IssueCounts {
            open,
            assigned,
            closed,
            all,
        })
    }

    /// Issue `number`'s timeline, oldest first, up to [`TIMELINE_PAGES`] pages. A server too old
    /// to have the endpoint (Gitea before 1.15) gives none.
    async fn timeline(
        &self,
        login: &str,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, IssueError> {
        let mut events = Vec::new();
        for page in 1..=TIMELINE_PAGES {
            let endpoint = format!(
                "{}/issues/{number}/timeline?limit={TIMELINE_LIMIT}&page={page}",
                self.repo_path()
            );
            let items = match self.api(login, "GET", &endpoint, None, cancel).await {
                Ok(Value::Array(items)) => items,
                Ok(_) | Err(IssueError::NotFound(_)) => break,
                Err(other) => return Err(other),
            };
            let full = items.len() >= TIMELINE_LIMIT;
            events.extend(items);
            if !full {
                break;
            }
        }
        Ok(events)
    }

    /// The signed-in account's username.
    async fn me(&self, login: &str, cancel: &CancellationToken) -> Result<String, IssueError> {
        let user = self.api(login, "GET", "/user", None, cancel).await?;
        text(&user, "login")
            .or_else(|| text(&user, "username"))
            .ok_or_else(|| IssueError::Failed("tea api sent a user with no login".to_owned()))
    }

    async fn do_list(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueSummary>, IssueError> {
        let login = self.login(cancel).await?;
        let assignee = match filter.assignee() {
            Some("@me") => Some(self.me(&login, cancel).await?),
            Some(name) => Some(name.to_owned()),
            None => None,
        };
        let limit = filter.capped_limit();
        let state = match filter.state {
            IssueStateFilter::Open => "open",
            IssueStateFilter::Closed => "closed",
            IssueStateFilter::All => "all",
        };
        let mut endpoint = format!(
            "{}/issues?type=issues&state={state}&limit={limit}&sort=recentupdate",
            self.repo_path()
        );
        let labels: Vec<String> = filter.labels.iter().map(|label| encode(label)).collect();
        if !labels.is_empty() {
            endpoint.push_str(&format!("&labels={}", labels.join(",")));
        }
        let query = filter.query.trim();
        if !query.is_empty() {
            endpoint.push_str(&format!("&q={}", encode(query)));
        }
        if let Some(assignee) = &assignee {
            endpoint.push_str(&format!("&assigned_by={}", encode(assignee)));
        }
        let json = self.api(&login, "GET", &endpoint, None, cancel).await?;
        // Gitea's `q` also searches bodies, which `IssueFilter::admits` does not; the safety net
        // checks everything else.
        let net = IssueFilter {
            query: String::new(),
            ..filter.clone()
        };
        let mut issues = Vec::new();
        for item in json.as_array().into_iter().flatten() {
            if is_pull_request(item) {
                continue;
            }
            let summary = parse_summary(item)?;
            if net.admits(&summary) {
                issues.push(summary);
            }
        }
        issues.truncate(limit);
        Ok(issues)
    }

    /// Pages come newest opened first, the one order every version has. Closed issues are asked for
    /// too and dropped here: pages are numbered, so an issue closed while they are read would
    /// otherwise move the next one onto a page already read.
    async fn do_changed_since(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<ChangedIssues, IssueError> {
        let login = self.login(cancel).await?;
        let endpoint = format!(
            "{}/issues?type=issues&state=all&since={}&limit={CHANGED_LIMIT}",
            self.repo_path(),
            encode(&rfc3339(since)?)
        );
        let mut issues = Vec::new();
        let mut read = 0_u64;
        for page in 1_u32.. {
            let (json, total) = self
                .get_with_total(&login, &format!("{endpoint}&page={page}"), cancel)
                .await?;
            let items = json.as_array().ok_or_else(|| {
                IssueError::Failed("tea api sent something other than a list of issues".to_owned())
            })?;
            let found = items
                .iter()
                .filter(|item| !is_pull_request(item))
                .map(parse_summary)
                .collect::<Result<Vec<_>, _>>()?;
            add_page(&mut issues, found)?;
            // A page may be shorter than asked for, so only the total or an empty page is the end.
            read += items.len() as u64;
            if items.is_empty() || total.is_some_and(|total| read >= total) {
                break;
            }
        }
        Ok(ChangedIssues::new(issues))
    }

    async fn do_get(&self, key: &str, cancel: &CancellationToken) -> Result<Issue, IssueError> {
        let number = issue_number(key)?;
        let login = self.login(cancel).await?;
        let endpoint = format!("{}/issues/{number}", self.repo_path());
        let comments = format!("{endpoint}/comments");
        let (issue, comments, timeline) = tokio::try_join!(
            self.api_issue(&login, "GET", &endpoint, None, key, cancel),
            self.api_issue(&login, "GET", &comments, None, key, cancel),
            self.timeline(&login, number, cancel),
        )?;
        parse_issue(&issue, &comments, &timeline)
    }

    async fn do_comment(
        &self,
        key: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        let number = issue_number(key)?;
        let body = comment_body(body)?;
        let login = self.login(cancel).await?;
        let endpoint = format!("{}/issues/{number}/comments", self.repo_path());
        let created = self
            .api_issue(
                &login,
                "POST",
                &endpoint,
                Some(&json!({ "body": body })),
                key,
                cancel,
            )
            .await?;
        Ok(parse_comment(&created))
    }

    async fn do_transitions(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueTransition>, IssueError> {
        let issue = self.do_get(key, cancel).await?;
        Ok(IssueTransition::forge_transitions(&issue.summary.state))
    }

    async fn do_transition(
        &self,
        key: &str,
        transition: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let number = issue_number(key)?;
        let state = match transition {
            "close" => "closed",
            "reopen" => "open",
            other => {
                return Err(IssueError::Invalid(format!(
                    "{other:?} is not a transition on a Forgejo issue: use close or reopen"
                )));
            }
        };
        let login = self.login(cancel).await?;
        let endpoint = format!("{}/issues/{number}", self.repo_path());
        let updated = self
            .api_issue(
                &login,
                "PATCH",
                &endpoint,
                Some(&json!({ "state": state })),
                key,
                cancel,
            )
            .await?;
        parse_summary(&updated)
    }

    async fn do_create(
        &self,
        issue: &NewIssue,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let issue = checked_new_issue(issue)?;
        let login = self.login(cancel).await?;
        let mut assignees = Vec::new();
        for assignee in &issue.assignees {
            assignees.push(if assignee == "@me" {
                self.me(&login, cancel).await?
            } else {
                assignee.clone()
            });
        }
        let mut body = json!({ "title": issue.title, "body": issue.body });
        if !assignees.is_empty() {
            body["assignees"] = json!(assignees);
        }
        if !issue.labels.is_empty() {
            // Gitea takes label ids, not names.
            let endpoint = format!("{}/labels?limit=100", self.repo_path());
            let known = self.api(&login, "GET", &endpoint, None, cancel).await?;
            body["labels"] = json!(label_ids(&known, &issue.labels)?);
        }
        let created = self
            .api(
                &login,
                "POST",
                &format!("{}/issues", self.repo_path()),
                Some(&body),
                cancel,
            )
            .await?;
        parse_summary(&created)
    }
}

impl IssueTracker for ForgejoTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::Forgejo
    }

    fn capabilities(&self) -> IssueCapabilities {
        capabilities()
    }

    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(self.do_counts(cancel))
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(self.do_list(filter, cancel))
    }

    fn changed_since<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(self.do_changed_since(since, cancel))
    }

    fn signed_in_user<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(async move {
            let login = self.login(cancel).await?;
            self.me(&login, cancel).await.map(IssueUser::named)
        })
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_get(key, cancel))
    }

    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(self.do_comment(key, body, cancel))
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(self.do_transitions(key, cancel))
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(self.do_transition(key, transition, cancel))
    }

    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(self.do_create(issue, cancel))
    }
}

/// Activity from the timeline and exact counts from `X-Total-Count`. Forgejo issues have no
/// priority, project, cycle, estimate or parent.
fn capabilities() -> IssueCapabilities {
    IssueCapabilities {
        activity: true,
        counts: true,
        ..IssueCapabilities::default()
    }
}

/// The `X-Total-Count` header among the status line and headers `tea api --include` prints.
fn total_count(headers: &str) -> Option<u64> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("x-total-count")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

/// The user's `PATH` plus the Homebrew folders a GUI-launched daemon lacks.
fn default_path() -> OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let extra = PathBuf::from(extra);
        if !dirs.contains(&extra) {
            dirs.push(extra);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// `text` percent-encoded for a path segment or a query value.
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

/// The name of the login in `tea login list --output json` whose URL is on `host`.
fn find_login(logins: &Value, host: &str) -> Option<String> {
    logins
        .as_array()
        .into_iter()
        .flatten()
        .find(|login| {
            text(login, "url").is_some_and(|url| {
                let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
                let authority = rest.split('/').next().unwrap_or_default();
                authority
                    .rsplit_once('@')
                    .map_or(authority, |(_, found)| found)
                    .eq_ignore_ascii_case(host)
            })
        })
        .and_then(|login| text(login, "name"))
}

/// A string field, or a number or boolean written as one.
fn text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

/// The login of a nested user object (`user`, `assignee`).
fn login_of(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .filter(|user| !user.is_null())
        .and_then(|user| text(user, "login").or_else(|| text(user, "username")))
}

/// Whether an entry of the issue list is a pull request, which Forgejo numbers and lists with issues.
fn is_pull_request(item: &Value) -> bool {
    item.get("pull_request").is_some_and(|pr| !pr.is_null())
}

/// The account that opened an issue. An imported issue's `user` is whoever ran the import, so it has
/// none: `original_author` is a name on another service.
fn opened_by(issue: &Value) -> Option<IssueUser> {
    if text(issue, "original_author").is_some() {
        return None;
    }
    login_of(issue, "user").map(IssueUser::named)
}

/// One issue as Forgejo's REST API describes it, without its body.
fn parse_summary(value: &Value) -> Result<IssueSummary, IssueError> {
    let key = text(value, "number")
        .ok_or_else(|| IssueError::Failed("tea api sent an issue with no number".to_owned()))?;
    let title = text(value, "title")
        .ok_or_else(|| IssueError::Failed(format!("tea api sent issue {key} with no title")))?;
    let state = match text(value, "state")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "closed" => IssueState::closed(),
        _ => IssueState::open(),
    };
    let mut assignees: Vec<String> = value
        .get("assignees")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|user| text(user, "login").or_else(|| text(user, "username")))
        .collect();
    if assignees.is_empty()
        && let Some(single) = login_of(value, "assignee")
    {
        assignees.push(single);
    }
    let labels = value
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| text(label, "name"))
        .map(IssueLabel::named)
        .collect();
    Ok(IssueSummary {
        tracker: IssueTrackerKind::Forgejo,
        key,
        title,
        state,
        assignees: assignees.into_iter().map(IssueUser::named).collect(),
        labels,
        url: text(value, "html_url").unwrap_or_default(),
        updated_at: text(value, "updated_at"),
        created_at: text(value, "created_at"),
        opened_by: opened_by(value),
        priority: None,
        project: None,
        cycle: None,
        estimate: None,
        parent: None,
    })
}

fn parse_comment(value: &Value) -> IssueComment {
    IssueComment {
        author: login_of(value, "user"),
        body: text(value, "body").unwrap_or_default(),
        created_at: text(value, "created_at"),
        ..IssueComment::default()
    }
}

/// An issue, its comments (a JSON array, oldest first as Forgejo sends them) and its timeline
/// events, oldest first.
fn parse_issue(issue: &Value, comments: &Value, timeline: &[Value]) -> Result<Issue, IssueError> {
    let author = login_of(issue, "user");
    let mut activity = vec![IssueActivity {
        actor: author.clone(),
        at: text(issue, "created_at"),
        change: IssueChange::Opened,
    }];
    activity.extend(timeline.iter().filter_map(timeline_activity));
    Ok(Issue {
        body: text(issue, "body").unwrap_or_default(),
        reporter: author.clone(),
        author,
        comments: comments
            .as_array()
            .into_iter()
            .flatten()
            .map(parse_comment)
            .collect(),
        activity,
        linked_pull_requests: linked_pull_requests(timeline),
        capabilities: capabilities(),
        ..Issue::new(parse_summary(issue)?)
    })
}

/// One timeline event as activity; `None` for a plain comment (the issue's comments show it)
/// and for an event missing what it is about.
fn timeline_activity(event: &Value) -> Option<IssueActivity> {
    let kind = text(event, "type")?;
    let change = match kind.as_str() {
        "comment" => return None,
        "close" => IssueChange::StateChanged {
            from: Some("open".to_owned()),
            to: "closed".to_owned(),
        },
        "reopen" => IssueChange::StateChanged {
            from: Some("closed".to_owned()),
            to: "open".to_owned(),
        },
        // Forgejo stores "1" as the content of an added label and nothing for a removed one.
        "label" => {
            let label = event.get("label").and_then(|label| text(label, "name"))?;
            if text(event, "body").as_deref() == Some("1") {
                IssueChange::LabelAdded { label }
            } else {
                IssueChange::LabelRemoved { label }
            }
        }
        "assignees" => {
            let assignee = login_of(event, "assignee")?;
            if event.get("removed_assignee").and_then(Value::as_bool) == Some(true) {
                IssueChange::AssigneeRemoved { assignee }
            } else {
                IssueChange::AssigneeAdded { assignee }
            }
        }
        other => IssueChange::Other {
            text: describe_event(event, other),
        },
    };
    Some(IssueActivity {
        actor: login_of(event, "user"),
        at: text(event, "created_at"),
        change,
    })
}

/// A timeline event this adapter has no [`IssueChange`] for, in words.
fn describe_event(event: &Value, kind: &str) -> String {
    let reference = || {
        event
            .get("ref_issue")
            .and_then(|issue| text(issue, "number"))
            .map_or_else(String::new, |number| format!(" in #{number}"))
    };
    let milestone = |key: &str| {
        event
            .get(key)
            .and_then(|milestone| text(milestone, "title"))
    };
    match kind {
        "issue_ref" | "pull_ref" | "comment_ref" => format!("referenced this issue{}", reference()),
        "commit_ref" => "referenced this issue in a commit".to_owned(),
        "milestone" => milestone("milestone").map_or_else(
            || "removed the milestone".to_owned(),
            |title| format!("set the milestone to {title}"),
        ),
        "change_title" => match (text(event, "old_title"), text(event, "new_title")) {
            (Some(old), Some(new)) => format!("changed the title from {old:?} to {new:?}"),
            _ => "changed the title".to_owned(),
        },
        "lock" => "locked the conversation".to_owned(),
        "unlock" => "unlocked the conversation".to_owned(),
        "pin" => "pinned the issue".to_owned(),
        "unpin" => "unpinned the issue".to_owned(),
        "added_deadline" => "set a due date".to_owned(),
        "modified_deadline" => "changed the due date".to_owned(),
        "removed_deadline" => "removed the due date".to_owned(),
        "add_dependency" => "added a dependency".to_owned(),
        "remove_dependency" => "removed a dependency".to_owned(),
        other => other.replace('_', " "),
    }
}

/// The pull requests the timeline ties to the issue: those that reference it (`pull_ref`) and
/// those with a comment that does (`comment_ref` on a pull), each once, in timeline order.
fn linked_pull_requests(timeline: &[Value]) -> Vec<LinkedPullRequest> {
    let mut linked: Vec<LinkedPullRequest> = Vec::new();
    for event in timeline {
        if !matches!(
            text(event, "type").as_deref(),
            Some("pull_ref" | "comment_ref")
        ) {
            continue;
        }
        let Some(pull) = event.get("ref_issue").filter(|issue| !issue.is_null()) else {
            continue;
        };
        let Some(meta) = pull.get("pull_request").filter(|meta| !meta.is_null()) else {
            continue;
        };
        let Some(number) = text(pull, "number") else {
            continue;
        };
        let state = if meta.get("merged").and_then(Value::as_bool) == Some(true) {
            LinkedPullRequestState::Merged
        } else if text(pull, "state").is_some_and(|state| state.eq_ignore_ascii_case("closed")) {
            LinkedPullRequestState::Closed
        } else {
            LinkedPullRequestState::Open
        };
        let url = text(pull, "html_url").unwrap_or_default();
        // A pull in another repository can share a number with one here; its URL cannot.
        if linked
            .iter()
            .any(|seen| seen.number == number && seen.url == url)
        {
            continue;
        }
        linked.push(LinkedPullRequest {
            number,
            title: text(pull, "title").unwrap_or_default(),
            url,
            state,
        });
    }
    linked
}

/// The ids of the labels `wanted` names among `known` (the repository's labels, as Forgejo
/// lists them); a name nobody has is [`IssueError::Invalid`].
fn label_ids(known: &Value, wanted: &[String]) -> Result<Vec<i64>, IssueError> {
    let known = known.as_array().map_or(&[][..], Vec::as_slice);
    wanted
        .iter()
        .map(|name| {
            known
                .iter()
                .find(|label| text(label, "name").is_some_and(|n| n.eq_ignore_ascii_case(name)))
                .and_then(|label| label.get("id").and_then(Value::as_i64))
                .ok_or_else(|| {
                    IssueError::Invalid(format!("this repository has no label named {name:?}"))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::cli::stub::Bin;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ISSUE: &str = r#"{"number":7,"title":"Crash on launch","state":"open","html_url":"https://git.example.com/o/r/issues/7","updated_at":"2026-12-01T10:00:00Z","created_at":"2026-11-30T09:00:00Z","body":"It crashes.","user":{"login":"alice"},"assignees":[{"login":"matt"}],"labels":[{"id":3,"name":"bug"},{"id":4,"name":"ui"}]}"#;
    const CLOSED: &str = r#"{"number":7,"title":"Crash on launch","state":"closed","html_url":"https://git.example.com/o/r/issues/7","assignees":null,"labels":[]}"#;
    const COMMENTS: &str =
        r#"[{"user":{"login":"bob"},"body":"Me too","created_at":"2026-12-01T09:00:00Z"}]"#;
    const LABELS: &str = r#"[{"id":3,"name":"bug"},{"id":4,"name":"ui"}]"#;
    /// Every event kind the adapter reads, plus a comment (skipped) and one it has no words for.
    const TIMELINE: &str = r#"[
{"type":"comment","user":{"login":"bob"},"body":"Me too","created_at":"2026-12-01T09:00:00Z"},
{"type":"label","user":{"login":"bob"},"body":"1","label":{"name":"bug"},"created_at":"2026-12-01T09:01:00Z"},
{"type":"label","user":{"login":"bob"},"body":"","label":{"name":"ui"},"created_at":"2026-12-01T09:02:00Z"},
{"type":"assignees","user":{"login":"alice"},"assignee":{"login":"matt"},"removed_assignee":false,"created_at":"2026-12-01T09:03:00Z"},
{"type":"assignees","user":{"login":"alice"},"assignee":{"login":"bob"},"removed_assignee":true,"created_at":"2026-12-01T09:04:00Z"},
{"type":"pull_ref","user":{"login":"matt"},"ref_issue":{"number":12,"title":"Fix the crash","state":"closed","html_url":"https://git.example.com/o/r/pulls/12","pull_request":{"merged":true}},"created_at":"2026-12-01T09:05:00Z"},
{"type":"comment_ref","user":{"login":"matt"},"ref_issue":{"number":13,"title":"Try another fix","state":"closed","html_url":"https://git.example.com/o/r/pulls/13","pull_request":{"merged":false}},"created_at":"2026-12-01T09:06:00Z"},
{"type":"comment_ref","user":{"login":"matt"},"ref_issue":{"number":9,"title":"An issue","state":"open","html_url":"https://git.example.com/o/r/issues/9","pull_request":null},"created_at":"2026-12-01T09:07:00Z"},
{"type":"pull_ref","user":{"login":"matt"},"ref_issue":{"number":14,"title":"Guard the launch","state":"open","html_url":"https://git.example.com/o/r/pulls/14","pull_request":{"merged":false}},"created_at":"2026-12-01T09:08:00Z"},
{"type":"pull_ref","user":{"login":"matt"},"ref_issue":{"number":12,"title":"Fix the crash","state":"closed","html_url":"https://git.example.com/o/r/pulls/12","pull_request":{"merged":true}},"created_at":"2026-12-01T09:09:00Z"},
{"type":"close","user":{"login":"matt"},"created_at":"2026-12-01T09:10:00Z"},
{"type":"reopen","user":{"login":"alice"},"created_at":"2026-12-01T09:11:00Z"},
{"type":"milestone","user":{"login":"alice"},"milestone":{"title":"v1"},"created_at":"2026-12-01T09:12:00Z"},
{"type":"change_target_branch","user":{"login":"alice"},"created_at":"2026-12-01T09:13:00Z"}
]"#;

    fn script() -> String {
        format!(
            r#"
for a in "$@"; do last="$a"; done
case "$1" in
login) echo '[{{"name":"other","url":"https://elsewhere.org"}},{{"name":"main","url":"https://git.example.com/"}}]'; exit 0;;
esac
case "$last" in
/user) echo '{{"login":"matt"}}';;
*limit=1)
  case "$last" in
  *assigned_by=matt*) n=3;; *state=open*) n=12;; *state=closed*) n=30;; *) n=0;;
  esac
  printf 'HTTP/1.1 200 OK\nContent-Type: application/json\nX-Total-Count: %s\n\n' "$n" >&2
  echo '[{ISSUE}]';;
/repos/o/r/issues/7/timeline*) echo '{TIMELINE}';;
*issues?type*) echo '[{ISSUE},{{"number":8,"title":"A pull","state":"open","pull_request":{{"merged":false}}}}]';;
/repos/o/r/issues/7/comments) echo '{COMMENTS}';;
/repos/o/r/labels*) echo '{LABELS}';;
/repos/o/r/issues/7) case "$*" in *PATCH*) echo '{CLOSED}';; *) echo '{ISSUE}';; esac;;
/repos/o/r/issues) echo '{ISSUE}';;
*) echo "unexpected $last" >&2; exit 1;;
esac
"#
        )
    }

    fn tracker(bin: &Bin) -> Result<ForgejoTracker, std::io::Error> {
        Ok(ForgejoTracker {
            tea: bin.stub("tea", &script())?.into_os_string(),
            path: None,
            dir: bin.path().to_path_buf(),
            host: "git.example.com".to_owned(),
            owner: "o".to_owned(),
            repo: "r".to_owned(),
        })
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|&item| item.to_owned()).collect()
    }

    #[test]
    fn remote_is_parsed_into_host_owner_and_repo() -> TestResult {
        for url in [
            "https://git.example.com/o/r.git",
            "git@git.example.com:o/r.git",
            "ssh://git@git.example.com/o/r",
        ] {
            let tracker = ForgejoTracker::for_remote(PathBuf::from("/tmp"), url)
                .ok_or("remote should parse")?;
            assert_eq!(
                (&*tracker.host, &*tracker.owner, &*tracker.repo),
                ("git.example.com", "o", "r")
            );
        }
        assert!(ForgejoTracker::for_remote(PathBuf::new(), "https://git.example.com/o").is_none());
        assert!(
            ForgejoTracker::for_remote(PathBuf::new(), "https://git.example.com/a/b/c").is_none()
        );
        assert!(ForgejoTracker::for_remote(PathBuf::new(), "file:///srv/git/r.git").is_none());
        Ok(())
    }

    #[test]
    fn the_login_is_the_one_on_the_remotes_host() -> TestResult {
        let logins: Value = serde_json::from_str(
            r#"[{"name":"a","url":"https://x.org"},{"name":"b","url":"https://me@Git.Example.com/"}]"#,
        )?;
        assert_eq!(find_login(&logins, "git.example.com").as_deref(), Some("b"));
        assert_eq!(find_login(&logins, "nope.org"), None);
        Ok(())
    }

    #[test]
    fn issues_and_comments_are_parsed() -> TestResult {
        let issue = parse_issue(
            &serde_json::from_str(ISSUE)?,
            &serde_json::from_str(COMMENTS)?,
            &[],
        )?;
        assert_eq!(issue.summary.key, "7");
        assert_eq!(issue.summary.state, IssueState::open());
        assert_eq!(issue.summary.assignees, vec![IssueUser::named("matt")]);
        assert_eq!(
            issue.summary.labels,
            vec![IssueLabel::named("bug"), IssueLabel::named("ui")]
        );
        assert_eq!(issue.summary.url, "https://git.example.com/o/r/issues/7");
        assert_eq!(
            issue.summary.updated_at.as_deref(),
            Some("2026-12-01T10:00:00Z")
        );
        assert_eq!(issue.body, "It crashes.");
        assert_eq!(issue.author.as_deref(), Some("alice"));
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].author.as_deref(), Some("bob"));
        let closed = parse_summary(&serde_json::from_str(CLOSED)?)?;
        assert_eq!(closed.state, IssueState::closed());
        assert!(closed.assignees.is_empty());
        Ok(())
    }

    #[test]
    fn label_names_resolve_to_ids_or_are_invalid() -> TestResult {
        let known: Value = serde_json::from_str(LABELS)?;
        assert_eq!(
            label_ids(&known, &["UI".to_owned(), "bug".to_owned()])?,
            vec![4, 3]
        );
        assert!(matches!(
            label_ids(&known, &["nope".to_owned()]),
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn list_asks_with_every_filter_and_drops_pull_requests() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin)?;
        let filter = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("@me".to_owned()),
            labels: vec!["bug".to_owned(), "ui".to_owned()],
            query: "crash".to_owned(),
            limit: 5,
            ..IssueFilter::default()
        };
        let issues = tracker.list(&filter, &CancellationToken::new()).await?;
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].key, "7");
        assert_eq!(
            bin.calls("tea"),
            vec![
                argv(&["login", "list", "--output", "json"]),
                argv(&["api", "--login", "main", "/user"]),
                argv(&[
                    "api",
                    "--login",
                    "main",
                    "/repos/o/r/issues?type=issues&state=all&limit=5&sort=recentupdate&labels=bug,ui&q=crash&assigned_by=matt"
                ]),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_the_issue_and_its_comments() -> TestResult {
        let bin = Bin::new()?;
        let issue = tracker(&bin)?.get("#7", &CancellationToken::new()).await?;
        assert_eq!(issue.summary.title, "Crash on launch");
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].body, "Me too");
        assert_eq!(issue.reporter.as_deref(), Some("alice"));
        assert_eq!(
            issue.capabilities,
            ForgejoTracker::for_remote(PathBuf::new(), "https://git.example.com/o/r")
                .ok_or("remote")?
                .capabilities()
        );
        // The three reads run at once, so only the login call's place is fixed.
        let mut calls = bin.calls("tea");
        assert_eq!(
            calls.remove(0),
            argv(&["login", "list", "--output", "json"])
        );
        calls.sort();
        assert_eq!(
            calls,
            vec![
                argv(&["api", "--login", "main", "/repos/o/r/issues/7"]),
                argv(&["api", "--login", "main", "/repos/o/r/issues/7/comments"]),
                argv(&[
                    "api",
                    "--login",
                    "main",
                    "/repos/o/r/issues/7/timeline?limit=50&page=1"
                ]),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn activity_starts_with_opened_and_follows_the_timeline() -> TestResult {
        let bin = Bin::new()?;
        let issue = tracker(&bin)?.get("7", &CancellationToken::new()).await?;
        let at = |actor: &str, minute: u32, change: IssueChange| IssueActivity {
            actor: Some(actor.to_owned()),
            at: Some(format!("2026-12-01T09:{minute:02}:00Z")),
            change,
        };
        let other = |text: &str| IssueChange::Other {
            text: text.to_owned(),
        };
        let mut expected = vec![IssueActivity {
            actor: Some("alice".to_owned()),
            at: Some("2026-11-30T09:00:00Z".to_owned()),
            change: IssueChange::Opened,
        }];
        expected.extend([
            at(
                "bob",
                1,
                IssueChange::LabelAdded {
                    label: "bug".to_owned(),
                },
            ),
            at(
                "bob",
                2,
                IssueChange::LabelRemoved {
                    label: "ui".to_owned(),
                },
            ),
            at(
                "alice",
                3,
                IssueChange::AssigneeAdded {
                    assignee: "matt".to_owned(),
                },
            ),
            at(
                "alice",
                4,
                IssueChange::AssigneeRemoved {
                    assignee: "bob".to_owned(),
                },
            ),
            at("matt", 5, other("referenced this issue in #12")),
            at("matt", 6, other("referenced this issue in #13")),
            at("matt", 7, other("referenced this issue in #9")),
            at("matt", 8, other("referenced this issue in #14")),
            at("matt", 9, other("referenced this issue in #12")),
            at(
                "matt",
                10,
                IssueChange::StateChanged {
                    from: Some("open".to_owned()),
                    to: "closed".to_owned(),
                },
            ),
            at(
                "alice",
                11,
                IssueChange::StateChanged {
                    from: Some("closed".to_owned()),
                    to: "open".to_owned(),
                },
            ),
            at("alice", 12, other("set the milestone to v1")),
            at("alice", 13, other("change target branch")),
        ]);
        assert_eq!(issue.activity, expected);
        Ok(())
    }

    #[tokio::test]
    async fn linked_pulls_come_from_references_with_their_state() -> TestResult {
        let bin = Bin::new()?;
        let issue = tracker(&bin)?.get("7", &CancellationToken::new()).await?;
        let linked: Vec<(&str, &str, LinkedPullRequestState)> = issue
            .linked_pull_requests
            .iter()
            .map(|pull| (pull.number.as_str(), pull.title.as_str(), pull.state))
            .collect();
        assert_eq!(
            linked,
            vec![
                ("12", "Fix the crash", LinkedPullRequestState::Merged),
                ("13", "Try another fix", LinkedPullRequestState::Closed),
                ("14", "Guard the launch", LinkedPullRequestState::Open),
            ]
        );
        assert_eq!(
            issue.linked_pull_requests[0].url,
            "https://git.example.com/o/r/pulls/12"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_full_timeline_page_asks_for_the_next() -> TestResult {
        let bin = Bin::new()?;
        let script = r#"
for a in "$@"; do last="$a"; done
case "$last" in
*page=1) printf '['; i=1; while [ $i -lt 50 ]; do printf '{"type":"close"},'; i=$((i+1)); done; echo '{"type":"close"}]';;
*page=2) echo '[{"type":"reopen"}]';;
*) echo "unexpected $last" >&2; exit 1;;
esac
"#;
        let mut tracker = tracker(&bin)?;
        tracker.tea = bin.stub("pager", script)?.into_os_string();
        let events = tracker
            .timeline("main", 7, &CancellationToken::new())
            .await?;
        assert_eq!(events.len(), TIMELINE_LIMIT + 1);
        assert_eq!(bin.calls("pager").len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_server_without_a_timeline_gives_no_events() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = tracker(&bin)?;
        tracker.tea = bin
            .stub("old", "echo '404 Not Found' >&2; exit 1")?
            .into_os_string();
        let events = tracker
            .timeline("main", 7, &CancellationToken::new())
            .await?;
        assert!(events.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn counts_are_exact_from_total_count_headers() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin)?;
        assert!(tracker.capabilities().counts);
        let counts = tracker.counts(&CancellationToken::new()).await?;
        assert_eq!(
            counts,
            IssueCounts {
                open: Some(IssueCount::exact(12)),
                assigned: Some(IssueCount::exact(3)),
                closed: Some(IssueCount::exact(30)),
                all: Some(IssueCount::exact(42)),
            }
        );
        let mut calls = bin.calls("tea");
        assert_eq!(
            calls.remove(0),
            argv(&["login", "list", "--output", "json"])
        );
        calls.sort();
        let include = |endpoint: &str| argv(&["api", "--login", "main", "--include", endpoint]);
        assert_eq!(
            calls,
            vec![
                include("/repos/o/r/issues?type=issues&state=closed&limit=1"),
                include("/repos/o/r/issues?type=issues&state=open&assigned_by=matt&limit=1"),
                include("/repos/o/r/issues?type=issues&state=open&limit=1"),
                argv(&["api", "--login", "main", "/user"]),
            ]
        );
        Ok(())
    }

    #[test]
    fn the_total_count_header_is_read_whatever_its_case() {
        assert_eq!(
            total_count("HTTP/1.1 200 OK\nx-total-count: 7\nLink: <a>\n\n"),
            Some(7)
        );
        assert_eq!(total_count("HTTP/1.1 200 OK\nContent-Type: json\n\n"), None);
    }

    #[test]
    fn capabilities_are_on_for_activity_and_counts_only() -> TestResult {
        let caps = ForgejoTracker::for_remote(PathBuf::new(), "https://codeberg.org/o/r.git")
            .ok_or("forgejo remote")?
            .capabilities();
        assert!(caps.activity && caps.counts);
        assert!(
            !(caps.priority
                || caps.set_priority
                || caps.project
                || caps.cycle
                || caps.estimate
                || caps.parent)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_comment_travels_on_stdin_not_argv() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin)?;
        // The stub answers the comments endpoint with an array; the adapter reads what it can.
        let _ = tracker
            .comment("7", "  secret body  ", &CancellationToken::new())
            .await;
        let calls = bin.calls("tea");
        assert_eq!(
            calls[1],
            argv(&[
                "api",
                "--login",
                "main",
                "--method",
                "POST",
                "--data",
                "@-",
                "/repos/o/r/issues/7/comments"
            ])
        );
        assert!(calls.iter().flatten().all(|arg| !arg.contains("secret")));
        assert_eq!(bin.stdin("tea"), r#"{"body":"secret body"}"#);
        Ok(())
    }

    #[tokio::test]
    async fn close_patches_the_state() -> TestResult {
        let bin = Bin::new()?;
        let issue = tracker(&bin)?
            .transition("7", "close", &CancellationToken::new())
            .await?;
        assert_eq!(issue.state, IssueState::closed());
        assert_eq!(
            bin.calls("tea")[1],
            argv(&[
                "api",
                "--login",
                "main",
                "--method",
                "PATCH",
                "--data",
                "@-",
                "/repos/o/r/issues/7"
            ])
        );
        assert_eq!(bin.stdin("tea"), r#"{"state":"closed"}"#);
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_transition_is_refused_before_tea_runs() -> TestResult {
        let bin = Bin::new()?;
        let result = tracker(&bin)?
            .transition("7", "start", &CancellationToken::new())
            .await;
        assert!(matches!(result, Err(IssueError::Invalid(_))));
        assert!(bin.calls("tea").is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn create_resolves_labels_to_ids() -> TestResult {
        let bin = Bin::new()?;
        let created = tracker(&bin)?
            .create(
                &NewIssue {
                    title: " Crash ".to_owned(),
                    body: "It crashes.".to_owned(),
                    labels: vec!["ui".to_owned(), "bug".to_owned()],
                    assignees: vec!["@me".to_owned()],
                },
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(created.key, "7");
        let calls = bin.calls("tea");
        assert_eq!(calls[1], argv(&["api", "--login", "main", "/user"]));
        assert_eq!(
            calls[2],
            argv(&["api", "--login", "main", "/repos/o/r/labels?limit=100"])
        );
        assert_eq!(
            calls[3],
            argv(&[
                "api",
                "--login",
                "main",
                "--method",
                "POST",
                "--data",
                "@-",
                "/repos/o/r/issues"
            ])
        );
        let sent: Value = serde_json::from_str(&bin.stdin("tea"))?;
        assert_eq!(
            sent,
            json!({"title":"Crash","body":"It crashes.","assignees":["matt"],"labels":[4,3]})
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_label_is_invalid_and_nothing_is_created() -> TestResult {
        let bin = Bin::new()?;
        let result = tracker(&bin)?
            .create(
                &NewIssue {
                    title: "x".to_owned(),
                    labels: vec!["nope".to_owned()],
                    ..NewIssue::default()
                },
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(result, Err(IssueError::Invalid(_))));
        assert!(
            bin.calls("tea")
                .iter()
                .all(|call| !call.contains(&"POST".to_owned()))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_host_without_a_login_is_unavailable() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = tracker(&bin)?;
        tracker.host = "unknown.example".to_owned();
        let result = tracker.get("7", &CancellationToken::new()).await;
        assert!(matches!(result, Err(IssueError::Unavailable(_))));
        Ok(())
    }

    /// A `tea` whose issue list has two pages, the server capping a page at 50 or sending `total`.
    fn changed_tracker(
        bin: &Bin,
        pages: &[Vec<Value>],
        total: Option<usize>,
    ) -> Result<ForgejoTracker, std::io::Error> {
        let mut script = String::from(
            "for a in \"$@\"; do last=\"$a\"; done\ncase \"$last\" in\n\
             json) echo '[{\"name\":\"main\",\"url\":\"https://git.example.com\"}]';;\n\
             /user) echo '{\"id\":1,\"login\":\"alice\"}';;\n",
        );
        for (at, page) in pages.iter().enumerate() {
            let header = total.map_or_else(String::new, |total| {
                format!("printf 'HTTP/1.1 200 OK\\nX-Total-Count: {total}\\n' >&2; ")
            });
            script.push_str(&format!(
                "*'&page={}') {header}echo '{}';;\n",
                at + 1,
                json!(page)
            ));
        }
        script.push_str("*) echo '[]';;\nesac");
        // After `tracker`, whose own stub has the same name.
        let mut tracker = tracker(bin)?;
        tracker.tea = bin.stub("tea", &script)?.into_os_string();
        Ok(tracker)
    }

    fn listed(number: u64, state: &str) -> Value {
        json!({ "number": number, "title": "Crash", "state": state, "user": { "login": "alice" },
            "original_author": "", "labels": [{ "id": 3, "name": "bug" }], "assignees": null,
            "created_at": format!("2026-01-01T{:02}:{:02}:00Z", number / 60, number % 60),
            "updated_at": "2026-02-01T00:00:00Z", "pull_request": null })
    }

    #[tokio::test]
    async fn every_page_of_changed_issues_is_read_without_pull_requests() -> TestResult {
        // Newest first, as the server lists them, 40 to a page though 50 were asked for.
        let mut all: Vec<Value> = (1..=120).rev().map(|n| listed(n, "open")).collect();
        all[5] = listed(115, "closed");
        all[6]["pull_request"] = json!({ "merged": false });
        let pages: Vec<Vec<Value>> = all.chunks(40).map(<[Value]>::to_vec).collect();
        let want: Vec<String> = (1..=120)
            .filter(|n| ![114, 115].contains(n))
            .map(|n| n.to_string())
            .collect();
        // With the total the last page ends it; without, the empty page after it does.
        for (total, lists) in [(Some(120), 3), (None, 4)] {
            let bin = Bin::new()?;
            let tea = changed_tracker(&bin, &pages, total)?;
            let changed = tea
                .changed_since(1_767_225_600_000, &CancellationToken::new())
                .await?;
            assert!(changed.sees_label_changes);
            let keys: Vec<String> = changed.issues.iter().map(|i| i.key.clone()).collect();
            assert_eq!(keys, want);
            let oldest = &changed.issues[0];
            assert_eq!(oldest.opened_by, Some(IssueUser::named("alice")));
            assert_eq!(oldest.created_at.as_deref(), Some("2026-01-01T00:01:00Z"));
            assert_eq!(oldest.labels, vec![IssueLabel::named("bug")]);
            let calls: Vec<String> = bin
                .calls("tea")
                .into_iter()
                .filter_map(|call| call.last().cloned())
                .filter(|last| last.contains("/issues?"))
                .collect();
            assert_eq!(calls.len(), lists);
            assert_eq!(
                calls[0],
                "/repos/o/r/issues?type=issues&state=all&since=2026-01-01T00%3A00%3A00Z\
                 &limit=50&page=1"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_does_not_turn_pages_is_an_error_not_a_loop() -> TestResult {
        let bin = Bin::new()?;
        let page = vec![listed(1, "open")];
        let tea = changed_tracker(&bin, &[page.clone(), page], None)?;
        let err = tea.changed_since(0, &CancellationToken::new()).await;
        assert!(
            matches!(&err, Err(IssueError::Failed(why)) if why.contains("twice")),
            "{err:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_signed_in_account_reads_as_an_author_does() -> TestResult {
        let bin = Bin::new()?;
        let me = changed_tracker(&bin, &[], None)?
            .signed_in_user(&CancellationToken::new())
            .await?;
        let mut issue = listed(7, "open");
        assert_eq!(parse_summary(&issue)?.opened_by, Some(me));
        // An imported issue names whoever imported it as its user.
        issue["original_author"] = json!("stranger");
        assert_eq!(parse_summary(&issue)?.opened_by, None);
        Ok(())
    }
}
