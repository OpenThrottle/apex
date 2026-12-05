//! GitHub issues through the `gh` CLI. Every call names its repository with `--repo owner/name`, so
//! none depends on the directory it runs in; only a repository with no remote falls back to `gh`
//! reading the checkout's remote.

use std::ffi::OsString;
use std::path::PathBuf;

use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueState, IssueStateFilter, IssueSummary, IssueTrackerKind,
    IssueTransition, NewIssue,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::cli::{Call, issue_number, parse_json, run};
use crate::{BoxFuture, IssueError, IssueTracker, checked_new_issue, comment_body};

/// The host `gh` talks to when `GH_HOST` is not set.
const DEFAULT_HOST: &str = "github.com";

/// The fields a listing and a summary are read from.
const SUMMARY_FIELDS: &str = "number,title,state,assignees,labels,url,updatedAt";

/// The fields a full issue is read from.
const ISSUE_FIELDS: &str =
    "number,title,state,assignees,labels,url,updatedAt,body,author,createdAt,comments";

/// One repository's GitHub issues, through the `gh` CLI.
#[derive(Clone, Debug)]
pub struct GhTracker {
    /// The `gh` program.
    pub gh: OsString,
    /// The `PATH` `gh` runs with; `None` keeps the daemon's. For tests.
    pub path: Option<OsString>,
    /// Where `gh` runs. With [`Self::repo`] set it does not matter; without, `gh` finds the
    /// repository from this checkout's remote.
    pub dir: PathBuf,
    /// The repository as `owner/name`, passed as `--repo` on every call.
    pub repo: Option<String>,
    /// The GitHub Enterprise host, `None` for github.com. Passed to `gh` as `GH_HOST`.
    pub host: Option<String>,
}

impl GhTracker {
    /// A tracker for the repository checked out in `dir`, on `host` (`None` or `github.com` for
    /// github.com).
    #[must_use]
    pub fn new(dir: PathBuf, host: Option<&str>) -> Self {
        Self {
            gh: "gh".into(),
            path: None,
            dir,
            repo: None,
            host: host.map(str::to_owned),
        }
    }

    /// Name the repository (`owner/name`) so no call depends on the directory. A blank name is
    /// the same as none.
    #[must_use]
    pub fn with_repo(mut self, repo: &str) -> Self {
        let repo = repo.trim();
        self.repo = (!repo.is_empty()).then(|| repo.to_owned());
        self
    }

    /// The `GH_HOST` to pass, if the host is not github.com.
    fn gh_host(&self) -> Option<&str> {
        self.host
            .as_deref()
            .map(str::trim)
            .filter(|host| !host.is_empty() && !host.eq_ignore_ascii_case(DEFAULT_HOST))
    }

    async fn gh(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let host = self.gh_host();
        let env: Vec<(&str, &str)> = host.map(|host| ("GH_HOST", host)).into_iter().collect();
        let mut full: Vec<&str> = args.to_vec();
        if let Some(repo) = self.repo.as_deref() {
            full.extend(["--repo", repo]);
        }
        let call = Call {
            program: &self.gh,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &full,
            env: &env,
            stdin,
        };
        run(&call, cancel).await
    }

    async fn view_summary(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let number = number.to_string();
        let out = self
            .gh(
                &["issue", "view", &number, "--json", SUMMARY_FIELDS],
                None,
                cancel,
            )
            .await?;
        parse_summary(&out)
    }

    async fn do_list(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueSummary>, IssueError> {
        let args = list_args(filter);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.gh(&argv, None, cancel).await?;
        let mut issues = parse_list(&out)?;
        issues.retain(|issue| filter.admits(issue));
        issues.truncate(filter.capped_limit());
        Ok(issues)
    }

    async fn do_get(&self, key: &str, cancel: &CancellationToken) -> Result<Issue, IssueError> {
        let number = issue_number(key)?.to_string();
        let out = self
            .gh(
                &["issue", "view", &number, "--json", ISSUE_FIELDS],
                None,
                cancel,
            )
            .await?;
        parse_issue(&out)
    }

    async fn do_comment(
        &self,
        key: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        let number = issue_number(key)?.to_string();
        let body = comment_body(body)?;
        self.gh(
            &["issue", "comment", &number, "--body-file", "-"],
            Some(body),
            cancel,
        )
        .await?;
        // `gh` prints only the comment's URL, so the rest is not known.
        Ok(IssueComment {
            author: None,
            body: body.to_owned(),
            created_at: None,
        })
    }

    async fn do_transitions(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueTransition>, IssueError> {
        let number = issue_number(key)?;
        let summary = self.view_summary(number, cancel).await?;
        Ok(IssueTransition::forge_transitions(&summary.state))
    }

    async fn do_transition(
        &self,
        key: &str,
        transition: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let number = issue_number(key)?;
        let verb = match transition {
            "close" => "close",
            "reopen" => "reopen",
            other => {
                return Err(IssueError::Invalid(format!(
                    "unknown transition {other:?}: a GitHub issue can be closed or reopened"
                )));
            }
        };
        let current = self.view_summary(number, cancel).await?;
        let allowed = IssueTransition::forge_transitions(&current.state);
        if !allowed.iter().any(|candidate| candidate.id == verb) {
            return Err(IssueError::Invalid(format!(
                "issue #{number} is {}; it cannot be {verb}d",
                current.state.name.to_lowercase()
            )));
        }
        let number_text = number.to_string();
        self.gh(&["issue", verb, &number_text], None, cancel)
            .await?;
        self.view_summary(number, cancel).await
    }

    async fn do_create(
        &self,
        issue: &NewIssue,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let issue = checked_new_issue(issue)?;
        let mut args: Vec<&str> = vec![
            "issue",
            "create",
            "--title",
            issue.title.as_str(),
            "--body-file",
            "-",
        ];
        for label in &issue.labels {
            args.push("--label");
            args.push(label);
        }
        for assignee in &issue.assignees {
            args.push("--assignee");
            args.push(assignee);
        }
        let out = self.gh(&args, Some(&issue.body), cancel).await?;
        let number = number_from_url(&out).ok_or_else(|| {
            IssueError::Failed(format!(
                "gh printed something unexpected for the new issue: {}",
                out.trim()
            ))
        })?;
        self.view_summary(number, cancel).await
    }
}

impl IssueTracker for GhTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::GitHub
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(self.do_list(filter, cancel))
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

/// The argv of `gh issue list` for `filter`.
fn list_args(filter: &IssueFilter) -> Vec<String> {
    let state = match filter.state {
        IssueStateFilter::Open => "open",
        IssueStateFilter::Closed => "closed",
        IssueStateFilter::All => "all",
    };
    let mut args: Vec<String> = [
        "issue",
        "list",
        "--json",
        SUMMARY_FIELDS,
        "--limit",
        &filter.capped_limit().to_string(),
        "--state",
        state,
    ]
    .iter()
    .map(|&arg| arg.to_owned())
    .collect();
    if let Some(assignee) = filter.assignee() {
        args.push("--assignee".to_owned());
        args.push(assignee.to_owned());
    }
    for label in &filter.labels {
        let label = label.trim();
        if !label.is_empty() {
            args.push("--label".to_owned());
            args.push(label.to_owned());
        }
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        args.push("--search".to_owned());
        args.push(query.to_owned());
    }
    args
}

/// The issue number at the end of the URL `gh issue create` prints.
fn number_from_url(out: &str) -> Option<u64> {
    out.lines()
        .rev()
        .find_map(|line| line.trim().rsplit('/').next()?.parse::<u64>().ok())
        .filter(|number| *number > 0)
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    login: Option<String>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
struct RawSummary {
    number: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    assignees: Option<Vec<Login>>,
    #[serde(default)]
    labels: Option<Vec<Label>>,
    #[serde(default)]
    url: Option<String>,
    #[serde(rename = "updatedAt", default)]
    updated_at: Option<String>,
}

#[derive(Deserialize)]
struct RawComment {
    #[serde(default)]
    author: Option<Login>,
    #[serde(default)]
    body: Option<String>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct RawIssue {
    #[serde(flatten)]
    summary: RawSummary,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    author: Option<Login>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<String>,
    #[serde(default)]
    comments: Option<Vec<RawComment>>,
}

impl RawSummary {
    fn into_summary(self) -> IssueSummary {
        let open = self
            .state
            .as_deref()
            .is_some_and(|state| state.eq_ignore_ascii_case("open"));
        IssueSummary {
            tracker: IssueTrackerKind::GitHub,
            key: self.number.to_string(),
            title: self.title.unwrap_or_default(),
            state: if open {
                IssueState::open()
            } else {
                IssueState::closed()
            },
            assignees: self
                .assignees
                .unwrap_or_default()
                .into_iter()
                .filter_map(|assignee| assignee.login)
                .collect(),
            labels: self
                .labels
                .unwrap_or_default()
                .into_iter()
                .map(|label| label.name)
                .collect(),
            url: self.url.unwrap_or_default(),
            updated_at: self.updated_at,
        }
    }
}

/// What `gh issue list --json …` prints.
fn parse_list(text: &str) -> Result<Vec<IssueSummary>, IssueError> {
    let raw: Vec<RawSummary> = parse_json("gh", text)?;
    Ok(raw.into_iter().map(RawSummary::into_summary).collect())
}

/// What `gh issue view --json …` prints, as a summary.
fn parse_summary(text: &str) -> Result<IssueSummary, IssueError> {
    let raw: RawSummary = parse_json("gh", text)?;
    Ok(raw.into_summary())
}

/// What `gh issue view --json …,body,author,createdAt,comments` prints.
fn parse_issue(text: &str) -> Result<Issue, IssueError> {
    let raw: RawIssue = parse_json("gh", text)?;
    Ok(Issue {
        summary: raw.summary.into_summary(),
        body: raw.body.unwrap_or_default(),
        author: raw.author.and_then(|author| author.login),
        created_at: raw.created_at,
        comments: raw
            .comments
            .unwrap_or_default()
            .into_iter()
            .map(|comment| IssueComment {
                author: comment.author.and_then(|author| author.login),
                body: comment.body.unwrap_or_default(),
                created_at: comment.created_at,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LIST: &str = r#"[
        {"number": 7, "title": "Crash on launch", "state": "OPEN",
         "assignees": [{"login": "alice"}], "labels": [{"name": "bug"}],
         "url": "https://github.com/o/r/issues/7", "updatedAt": "2026-01-02T03:04:05Z"},
        {"number": 3, "title": "Old", "state": "CLOSED", "assignees": null, "labels": [],
         "url": "https://github.com/o/r/issues/3"}
    ]"#;

    const VIEW: &str = r#"{
        "number": 7, "title": "Crash on launch", "state": "OPEN",
        "assignees": [], "labels": [{"name": "bug"}],
        "url": "https://github.com/o/r/issues/7", "updatedAt": "2026-01-02T03:04:05Z",
        "body": "It crashes.", "author": {"login": "alice"}, "createdAt": "2026-01-01T00:00:00Z",
        "comments": [
            {"author": {"login": "bob"}, "body": "Me too", "createdAt": "2026-01-01T01:00:00Z"},
            {"author": null, "body": null}
        ]
    }"#;

    #[test]
    fn list_output_is_parsed() -> TestResult {
        let issues = parse_list(LIST)?;
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].key, "7");
        assert_eq!(issues[0].state, IssueState::open());
        assert_eq!(issues[0].assignees, vec!["alice"]);
        assert_eq!(issues[0].labels, vec!["bug"]);
        assert_eq!(
            issues[0].updated_at.as_deref(),
            Some("2026-01-02T03:04:05Z")
        );
        assert_eq!(issues[1].state, IssueState::closed());
        assert!(issues[1].assignees.is_empty());
        assert_eq!(issues[1].updated_at, None);
        assert_eq!(issues[1].tracker, IssueTrackerKind::GitHub);
        Ok(())
    }

    #[test]
    fn view_output_is_parsed_with_missing_fields() -> TestResult {
        let issue = parse_issue(VIEW)?;
        assert_eq!(issue.summary.key, "7");
        assert_eq!(issue.body, "It crashes.");
        assert_eq!(issue.author.as_deref(), Some("alice"));
        assert_eq!(issue.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(issue.comments.len(), 2);
        assert_eq!(issue.comments[0].author.as_deref(), Some("bob"));
        assert_eq!(issue.comments[1].author, None);
        assert_eq!(issue.comments[1].body, "");

        let bare = parse_issue(r#"{"number": 9, "state": "CLOSED"}"#)?;
        assert_eq!(bare.summary.title, "");
        assert_eq!(bare.body, "");
        assert!(bare.comments.is_empty());
        assert!(matches!(parse_issue("nope"), Err(IssueError::Failed(_))));
        Ok(())
    }

    #[test]
    fn created_issue_number_comes_from_the_url() {
        assert_eq!(
            number_from_url("\nhttps://github.com/o/r/issues/42\n"),
            Some(42)
        );
        assert_eq!(number_from_url("no url"), None);
    }

    fn tracker(bin: &Bin, program: std::path::PathBuf) -> GhTracker {
        GhTracker {
            gh: program.into_os_string(),
            path: None,
            dir: bin.path().to_path_buf(),
            repo: None,
            host: None,
        }
    }

    /// A stub `gh` that answers `issue view` with `view_json` and `issue create` with a URL.
    fn stub_gh(bin: &Bin, view_json: &str) -> std::io::Result<std::path::PathBuf> {
        bin.stub(
            "gh",
            &format!(
                "case \"$1 $2\" in\n\
                 'issue view') cat <<'JSON'\n{view_json}\nJSON\n;;\n\
                 'issue list') cat <<'JSON'\n{LIST}\nJSON\n;;\n\
                 'issue create') echo https://github.com/o/r/issues/7;;\n\
                 *) echo ok;;\nesac"
            ),
        )
    }

    #[tokio::test]
    async fn every_call_names_the_repository_so_no_checkout_is_read() -> TestResult {
        let bin = Bin::new()?;
        let mut gh = tracker(&bin, stub_gh(&bin, VIEW)?).with_repo(" o/r ");
        // A folder that is not a git repository: nothing may depend on it.
        gh.dir = bin.path().join("not-a-checkout");
        std::fs::create_dir(&gh.dir)?;
        let cancel = CancellationToken::new();
        gh.list(&IssueFilter::default(), &cancel).await?;
        gh.get("7", &cancel).await?;
        gh.comment("7", "hi", &cancel).await?;
        gh.transition("7", "close", &cancel).await?;
        gh.create(
            &NewIssue {
                title: "T".to_owned(),
                ..NewIssue::default()
            },
            &cancel,
        )
        .await?;
        let calls = bin.calls("gh");
        assert!(calls.len() >= 5);
        for call in &calls {
            let at = call.iter().position(|arg| arg == "--repo");
            let at = at.ok_or_else(|| format!("no --repo in {call:?}"))?;
            assert_eq!(call.get(at + 1).map(String::as_str), Some("o/r"));
            assert_eq!(at + 2, call.len(), "--repo comes last: {call:?}");
        }
        assert_eq!(calls[0][..3], ["issue", "list", "--json"]);
        Ok(())
    }

    #[tokio::test]
    async fn without_a_repository_name_gh_is_left_to_read_the_checkout() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?).with_repo("  ");
        gh.get("7", &CancellationToken::new()).await?;
        assert!(bin.calls("gh")[0].iter().all(|arg| arg != "--repo"));
        Ok(())
    }

    #[tokio::test]
    async fn list_passes_every_filter() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let filter = IssueFilter {
            state: IssueStateFilter::All,
            assignee: Some("@me".to_owned()),
            labels: vec!["bug".to_owned(), "ui".to_owned()],
            query: " crash ".to_owned(),
            limit: 20,
        };
        let issues = gh.list(&filter, &CancellationToken::new()).await?;
        // The stub ignores filters; the safety net drops what the filter does not admit.
        assert!(issues.is_empty());
        assert_eq!(
            bin.calls("gh"),
            vec![vec![
                "issue",
                "list",
                "--json",
                SUMMARY_FIELDS,
                "--limit",
                "20",
                "--state",
                "all",
                "--assignee",
                "@me",
                "--label",
                "bug",
                "--label",
                "ui",
                "--search",
                "crash",
            ]]
        );
        Ok(())
    }

    #[tokio::test]
    async fn plain_list_returns_open_issues() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let issues = gh
            .list(&IssueFilter::default(), &CancellationToken::new())
            .await?;
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].key, "7");
        assert_eq!(
            bin.calls("gh")[0],
            vec![
                "issue",
                "list",
                "--json",
                SUMMARY_FIELDS,
                "--limit",
                "50",
                "--state",
                "open"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_the_full_issue() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let issue = gh.get("#7", &CancellationToken::new()).await?;
        assert_eq!(issue.body, "It crashes.");
        assert_eq!(
            bin.calls("gh"),
            vec![vec!["issue", "view", "7", "--json", ISSUE_FIELDS]]
        );
        assert!(matches!(
            gh.get("ENG-1", &CancellationToken::new()).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn comment_body_goes_on_stdin() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let comment = gh
            .comment("7", "  Looks like a race.\n", &CancellationToken::new())
            .await?;
        assert_eq!(comment.body, "Looks like a race.");
        assert_eq!(comment.author, None);
        assert_eq!(
            bin.calls("gh"),
            vec![vec!["issue", "comment", "7", "--body-file", "-"]]
        );
        assert_eq!(bin.stdin("gh"), "Looks like a race.");
        assert!(matches!(
            gh.comment("7", "  ", &CancellationToken::new()).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn transitions_follow_the_state() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        assert_eq!(
            gh.transitions("7", &CancellationToken::new()).await?,
            vec![IssueTransition::close()]
        );
        Ok(())
    }

    #[tokio::test]
    async fn close_runs_gh_issue_close() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let summary = gh
            .transition("#7", "close", &CancellationToken::new())
            .await?;
        assert_eq!(summary.key, "7");
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[1], vec!["issue", "close", "7"]);
        assert_eq!(calls[2][..3], ["issue", "view", "7"]);
        Ok(())
    }

    #[tokio::test]
    async fn an_invalid_transition_is_refused() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let cancel = CancellationToken::new();
        // Unknown id: refused before gh is run at all.
        assert!(matches!(
            gh.transition("7", "start", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(bin.calls("gh").is_empty());
        // Reopening an open issue: refused after reading its state, never reopened.
        assert!(matches!(
            gh.transition("7", "reopen", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(bin.calls("gh").iter().all(|call| call[1] != "reopen"));
        Ok(())
    }

    #[tokio::test]
    async fn create_sends_flags_and_body_on_stdin() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let summary = gh
            .create(
                &NewIssue {
                    title: " Crash ".to_owned(),
                    body: "It crashes.\n".to_owned(),
                    labels: vec!["bug".to_owned(), "ui".to_owned()],
                    assignees: vec!["alice".to_owned()],
                },
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(summary.key, "7");
        let calls = bin.calls("gh");
        assert_eq!(
            calls[0],
            vec![
                "issue",
                "create",
                "--title",
                "Crash",
                "--body-file",
                "-",
                "--label",
                "bug",
                "--label",
                "ui",
                "--assignee",
                "alice",
            ]
        );
        assert_eq!(calls[1][..3], ["issue", "view", "7"]);
        assert_eq!(bin.stdin("gh"), "It crashes.");
        assert!(matches!(
            gh.create(&NewIssue::default(), &CancellationToken::new())
                .await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[test]
    fn host_is_passed_only_for_enterprise() {
        let dir = PathBuf::from("/tmp");
        assert_eq!(GhTracker::new(dir.clone(), None).gh_host(), None);
        assert_eq!(
            GhTracker::new(dir.clone(), Some("github.com")).gh_host(),
            None
        );
        assert_eq!(
            GhTracker::new(dir, Some("git.example.com")).gh_host(),
            Some("git.example.com")
        );
    }
}
