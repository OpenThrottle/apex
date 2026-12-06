//! GitLab issues through the `glab` CLI, over its REST API (`glab api`), so the JSON is the API's
//! and not a CLI's table. `:fullpath` is `glab`'s placeholder for the checkout's project path; a tracker that knows its
//! project path sends that instead, so the call does not depend on the directory.

use std::ffi::OsString;
use std::path::PathBuf;

use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueLabel, IssueState, IssueStateFilter, IssueSummary,
    IssueTrackerKind, IssueTransition, IssueUser, NewIssue,
};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::cli::{Call, issue_number, parse_json, run};
use crate::{BoxFuture, IssueError, IssueTracker, checked_new_issue, comment_body};

/// The host `glab` talks to when `GITLAB_HOST` is not set.
const DEFAULT_HOST: &str = "gitlab.com";
/// Comments read with an issue.
const NOTES_PER_PAGE: &str = "100";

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

    async fn get_json(
        &self,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        self.glab(&["api", "--method", "GET", endpoint], None, cancel)
            .await
    }

    /// Send `body` (JSON, on stdin) with `method` to `endpoint`.
    async fn send_json(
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

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let number = issue_number(key)?;
            let text = self.get_json(&issue_path(number), cancel).await?;
            let (summary, body, author, created_at) = parse_issue(&text)?;
            let notes = self
                .get_json(
                    &format!(
                        "{}/notes?sort=asc&per_page={NOTES_PER_PAGE}",
                        issue_path(number)
                    ),
                    cancel,
                )
                .await?;
            Ok(Issue {
                body,
                author,
                created_at,
                comments: parse_notes(&notes)?,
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

/// `projects/:fullpath/issues/<number>`.
fn issue_path(number: u64) -> String {
    format!("projects/:fullpath/issues/{number}")
}

/// Percent-encode `value` for a query string: everything but unreserved characters.
fn encode(value: &str) -> String {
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
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        }
    }
}

/// The issues in a listing's JSON.
fn parse_summaries(text: &str) -> Result<Vec<IssueSummary>, IssueError> {
    let raw: Vec<RawIssue> = parse_json("glab", text)?;
    Ok(raw.iter().map(RawIssue::summary).collect())
}

/// One issue's JSON: its summary, body, author and creation time.
fn parse_issue(
    text: &str,
) -> Result<(IssueSummary, String, Option<String>, Option<String>), IssueError> {
    let raw: RawIssue = parse_json("glab", text)?;
    Ok((
        raw.summary(),
        raw.description.clone().unwrap_or_default(),
        raw.author.map(|author| author.username),
        raw.created_at,
    ))
}

/// An issue's notes as comments, dropping the system ones ("changed the description").
fn parse_notes(text: &str) -> Result<Vec<IssueComment>, IssueError> {
    let raw: Vec<RawNote> = parse_json("glab", text)?;
    Ok(raw
        .into_iter()
        .filter(|note| !note.system)
        .map(RawNote::into_comment)
        .collect())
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
        let (summary, body, author, created) = parse_issue(ISSUE)?;
        assert_eq!(summary.title, "Crash on launch");
        assert_eq!(body, "It crashes.");
        assert_eq!(author.as_deref(), Some("bob"));
        assert_eq!(created.as_deref(), Some("2026-01-01T00:00:00Z"));
        let (_, body, author, _) = parse_issue(CLOSED)?;
        assert!(body.is_empty() && author.is_none());
        Ok(())
    }

    #[test]
    fn system_notes_are_dropped() -> TestResult {
        let comments = parse_notes(NOTES)?;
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

    #[tokio::test]
    async fn getting_reads_the_issue_and_its_notes() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            &format!(
                "case \"$*\" in *notes*) echo '{}';; *) echo '{}';; esac",
                NOTES.replace('\n', " "),
                ISSUE.replace('\n', " ")
            ),
        )?;
        let issue = tracker.get("#7", &CancellationToken::new()).await?;
        assert_eq!(issue.body, "It crashes.");
        assert_eq!(issue.comments.len(), 1);
        let calls = bin.calls("glab");
        assert_eq!(calls[0][3], "projects/:fullpath/issues/7");
        assert_eq!(
            calls[1][3],
            "projects/:fullpath/issues/7/notes?sort=asc&per_page=100"
        );
        Ok(())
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
}
