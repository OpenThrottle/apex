//! The open pull requests opened or changed since a moment, for the automations that start on new
//! ones (OT plan a499dbeb): through every page of `pull_page`'s listings on GitLab, Forgejo (and
//! Gitea) and Azure DevOps. GitHub's own query is in `pull_search`.

use std::collections::BTreeMap;

use ot_store::domain::{
    PULL_REQUEST_LIST_LIMIT, PullRequestFilter, PullRequestSort, PullRequestSortOrder,
    PullRequestStateFilter, RepositoryPullRequest, RepositoryPullRequestState,
};
use tokio_util::sync::CancellationToken;

use super::pull_page::{PageAt, PullRequestAskPart, PullRequestPage, PullRequestPageAsk};
use super::pulls::TEA_PAGE;
use super::{AzureTracker, ForgejoTracker, GlabTracker};
use crate::{IssueError, timestamp_ms};

/// What the pages read so far hold.
#[derive(Debug)]
pub(crate) struct Changes {
    /// Unix milliseconds, on a whole second: some forges give no finer times.
    since: i64,
    found: BTreeMap<u64, RepositoryPullRequest>,
    last_page: Vec<u64>,
}

impl Changes {
    pub(crate) fn new(since: i64) -> Self {
        Self {
            since: since.div_euclid(1000) * 1000,
            found: BTreeMap::new(),
            last_page: Vec::new(),
        }
    }

    /// Whether `pull` last changed before the moment. One without a readable time may have changed.
    fn is_older(&self, pull: &RepositoryPullRequest) -> bool {
        pull.updated_at
            .as_deref()
            .and_then(timestamp_ms)
            .is_some_and(|at| at < self.since)
    }

    /// Add a page; whether it holds one that changed before the moment, after which a listing of the
    /// latest changed first has nothing more.
    ///
    /// # Errors
    /// The same page as the one before: the server does not turn pages, and would be asked forever.
    pub(crate) fn add(&mut self, page: Vec<RepositoryPullRequest>) -> Result<bool, IssueError> {
        let numbers: Vec<u64> = page.iter().map(|pull| pull.number).collect();
        if !numbers.is_empty() && numbers == self.last_page {
            return Err(IssueError::Failed(
                "the forge sent the same page of pull requests twice".to_owned(),
            ));
        }
        self.last_page = numbers;
        let older = page.iter().any(|pull| self.is_older(pull));
        // One that a page which shifted brings again is as it is now.
        self.found
            .extend(page.into_iter().map(|pull| (pull.number, pull)));
        Ok(older)
    }

    /// The open ones that changed, oldest opened first. One without a readable date comes last.
    pub(crate) fn finish(mut self) -> Vec<RepositoryPullRequest> {
        let found = std::mem::take(&mut self.found);
        let mut pulls: Vec<RepositoryPullRequest> = found
            .into_values()
            .filter(|pull| pull.state == RepositoryPullRequestState::Open && !self.is_older(pull))
            .collect();
        pulls.sort_by_cached_key(|pull| {
            let opened = pull.created_at.as_deref().and_then(timestamp_ms);
            (opened.unwrap_or(i64::MAX), pull.number)
        });
        pulls
    }
}

/// The ask for the first page: everything in `state`, latest changed first.
fn first_page(state: PullRequestStateFilter) -> PullRequestPageAsk {
    PullRequestPageAsk {
        filter: PullRequestFilter {
            state,
            ..PullRequestFilter::default()
        },
        sort: PullRequestSort::Updated,
        order: PullRequestSortOrder::Descending,
        page_size: PULL_REQUEST_LIST_LIMIT,
        ..PullRequestPageAsk::default()
    }
}

/// Add `page`; whether the listing may hold more that changed.
fn add(changes: &mut Changes, page: PullRequestPage) -> Result<bool, IssueError> {
    let in_order = !page.unapplied.contains(&PullRequestAskPart::Order);
    let rows = page.rows.into_iter().map(|row| row.pull_request).collect();
    let older = changes.add(rows)?;
    Ok(!(older && in_order))
}

impl GlabTracker {
    /// Closed and merged ones are asked for too, and dropped at the end: pages are numbered, so one
    /// that leaves the list while it is read would move the next onto a page already read.
    pub(super) async fn fetch_changed(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let mut changes = Changes::new(since);
        let mut ask = first_page(PullRequestStateFilter::All);
        loop {
            let mut page = self.fetch_page(&ask, cancel).await?;
            ask.position = page.next.take();
            if !add(&mut changes, page)? || ask.position.is_none() {
                return Ok(changes.finish());
            }
        }
    }
}

impl ForgejoTracker {
    /// Closed and merged ones are asked for too, as on GitLab. A server may serve smaller pages than
    /// asked for, so without a count only an empty page is the end.
    pub(super) async fn fetch_changed(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let mut changes = Changes::new(since);
        let mut ask = first_page(PullRequestStateFilter::All);
        loop {
            let mut page = self.fetch_page(&ask, cancel).await?;
            let mut next = page.next.take();
            if next.is_none() && page.total.is_none() && !page.rows.is_empty() {
                next = Some(PageAt::of(&ask, TEA_PAGE)?.after(page.rows.len()));
            }
            ask.position = next;
            if !add(&mut changes, page)? || ask.position.is_none() {
                return Ok(changes.finish());
            }
        }
    }
}

impl AzureTracker {
    /// `az` gives no time of the last change and lists by creation only, so this is every open one.
    /// One that a closing pull request moves out of the pages is in the next call's.
    pub(super) async fn fetch_changed(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let mut changes = Changes::new(since);
        let mut ask = first_page(PullRequestStateFilter::Open);
        loop {
            let mut page = self.fetch_page(&ask, cancel).await?;
            ask.position = page.next.take();
            add(&mut changes, page)?;
            if ask.position.is_none() {
                return Ok(changes.finish());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_store::domain::IssueUser;
    use serde_json::{Value, json};

    use super::super::GhTracker;
    use super::super::cli::stub::Bin;
    use super::*;
    use crate::PullRequestSource as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Two pages in a row, latest changed first, asked of `cli/cli`, `gitlab-org/cli` and
    /// `code.forgejo.org/forgejo/runner` on 2027-01-01 (three, three and four to a page), with the
    /// fields nothing reads left out.
    const GITHUB: &str = include_str!("pull_fixtures/github_changed.json");
    const GITLAB: &str = include_str!("pull_fixtures/gitlab_changed.json");
    const FORGEJO: &str = include_str!("pull_fixtures/forgejo_changed.json");

    fn at(time: &str) -> Result<i64, &'static str> {
        timestamp_ms(time).ok_or("a time")
    }

    fn numbers(pulls: &[RepositoryPullRequest]) -> Vec<u64> {
        pulls.iter().map(|pull| pull.number).collect()
    }

    fn forks(pulls: &[RepositoryPullRequest]) -> Vec<Option<bool>> {
        pulls.iter().map(|pull| pull.from_fork).collect()
    }

    fn heredoc(text: &str) -> String {
        format!("cat <<'JSON'\n{text}\nJSON\n")
    }

    fn glab(bin: &Bin, pages: &[Value]) -> std::io::Result<GlabTracker> {
        let mut script = "case \"$5\" in\n".to_owned();
        for (n, page) in pages.iter().enumerate() {
            let next = if n + 1 < pages.len() {
                (n + 2).to_string()
            } else {
                String::new()
            };
            let answer = heredoc(&format!("HTTP/2.0 200 OK\nX-Next-Page: {next}\n\n{page}"));
            script.push_str(&format!("*'&page={}&'*) {answer};;\n", n + 1));
        }
        script.push_str("esac");
        let mut tracker =
            GlabTracker::new(bin.path().to_path_buf(), None).with_project("gitlab-org/cli");
        tracker.glab = bin.stub("glab", &script)?.into_os_string();
        Ok(tracker)
    }

    /// A `tea` with `pages`, then empty ones; `total` is the count it sends, when it does.
    fn tea(
        bin: &Bin,
        pages: &[Value],
        total: Option<usize>,
    ) -> Result<ForgejoTracker, Box<dyn std::error::Error>> {
        let mut script = "for a in \"$@\"; do last=\"$a\"; done\ncase \"$last\" in\n\
             json) echo '[{\"name\":\"main\",\"url\":\"https://code.forgejo.org\"}]';;\n"
            .to_owned();
        for (n, page) in pages.iter().enumerate() {
            let header = total.map_or_else(String::new, |total| {
                format!("printf 'HTTP/1.1 200 OK\\nX-Total-Count: {total}\\n\\n' >&2\n")
            });
            script.push_str(&format!(
                "*'&page={}&'*) {header}{};;\n",
                n + 1,
                heredoc(&page.to_string())
            ));
        }
        script.push_str("*) echo '[]';;\nesac");
        let mut tracker = ForgejoTracker::for_remote(
            bin.path().to_path_buf(),
            "https://code.forgejo.org/forgejo/runner",
        )
        .ok_or("a remote")?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", &script)?.into_os_string();
        Ok(tracker)
    }

    fn lists(bin: &Bin) -> Vec<String> {
        bin.calls("tea")
            .into_iter()
            .filter_map(|call| call.last().cloned())
            .filter(|last| last.contains("/pulls?"))
            .collect()
    }

    #[tokio::test]
    async fn github_reads_pages_until_one_changed_before_the_moment() -> TestResult {
        let pages: Vec<Value> = serde_json::from_str(GITHUB)?;
        let end = pages[0]
            .pointer("/data/repository/pullRequests/pageInfo/endCursor")
            .and_then(Value::as_str)
            .ok_or("a cursor")?;
        let bin = Bin::new()?;
        // The stub answers by the cursor in the body it was just sent, and keeps every body.
        let (sent, bodies) = (bin.path().join("gh.stdin"), bin.path().join("bodies"));
        let script = format!(
            "body=$(cat '{sent}')\n: > '{sent}'\nprintf '%s\\n' \"$body\" >> '{bodies}'\n\
             case \"$body\" in\n*'{end}'*) {};;\n*) {};;\nesac",
            heredoc(&pages[1].to_string()),
            heredoc(&pages[0].to_string()),
            sent = sent.display(),
            bodies = bodies.display(),
        );
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("cli/cli");
        tracker.gh = bin.stub("gh", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        // 15257 changed at 17:37:52 and is out; the page says there are more, which are older.
        let found = tracker
            .changed_pull_requests(at("2026-12-31T17:38:01.9Z")?, &cancel)
            .await?;
        assert_eq!(numbers(&found), [15266, 15267, 15268, 15502]);
        assert_eq!(
            forks(&found),
            [Some(false), Some(false), Some(false), Some(true)]
        );
        assert_eq!(found[3].draft, Some(true));
        assert_eq!(found[3].labels, ["needs-triage", "external"]);
        assert_eq!(found[3].opened_by, Some(IssueUser::named("liusonglei796")));
        assert_eq!(found[3].base.as_deref(), Some("trunk"));
        assert_eq!(bin.calls("gh").len(), 2);

        // One page is enough when it ends before the moment.
        let found = tracker
            .changed_pull_requests(at("2027-01-01T00:00:00Z")?, &cancel)
            .await?;
        assert_eq!(numbers(&found), [15502]);
        assert_eq!(bin.calls("gh").len(), 3);
        let bodies = std::fs::read_to_string(&bodies)?;
        let first: Value = serde_json::from_str(bodies.lines().next().ok_or("a body")?)?;
        assert_eq!(
            first["variables"],
            json!({"owner": "cli", "name": "cli", "after": null})
        );

        // A cursor that leads nowhere ends in an error, and so does a repository it cannot see.
        let hidden = json!({"data": {"repository": null}, "errors": [{"message": "Could not \
            resolve to a Repository", "path": ["repository"]}]});
        for (answer, why) in [(&pages[0], "twice"), (&hidden, "Could not resolve")] {
            let bin = Bin::new()?;
            tracker.gh = bin
                .stub("gh", &heredoc(&answer.to_string()))?
                .into_os_string();
            let err = tracker.changed_pull_requests(0, &cancel).await;
            assert!(
                matches!(&err, Err(IssueError::Failed(text)) if text.contains(why)),
                "{err:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_reads_pages_until_one_changed_before_the_moment() -> TestResult {
        let mut pages: Vec<Value> = serde_json::from_str(GITLAB)?;
        // The source project is gone: nothing says where the branch is.
        pages[0][1]["source_project_id"] = Value::Null;
        pages[1][0]["state"] = json!("merged");
        // A page is read past the moment, and no further.
        pages.push(json!("never read"));
        let bin = Bin::new()?;
        let tracker = glab(&bin, &pages)?;
        let found = tracker
            .changed_pull_requests(at("2027-01-01T00:50:20Z")?, &CancellationToken::new())
            .await?;
        assert_eq!(numbers(&found), [4216, 4873, 4878, 4893]);
        assert_eq!(forks(&found), [Some(false), Some(false), None, Some(true)]);
        assert_eq!(found[1].draft, Some(true));
        assert_eq!(found[1].opened_by, Some(IssueUser::named("bbodenmiller")));
        let calls = bin.calls("glab");
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[1][4],
            "projects/gitlab-org%2Fcli/merge_requests?state=all&page=2&per_page=100\
             &order_by=updated_at&sort=desc"
        );
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_reads_pages_until_one_changed_before_the_moment() -> TestResult {
        let pages: Vec<Value> = serde_json::from_str(FORGEJO)?;
        let cancel = CancellationToken::new();
        // The server serves four to a page though fifty were asked for, with a count and without.
        for total in [Some(1353), None] {
            let bin = Bin::new()?;
            let tracker = tea(&bin, &pages, total)?;
            let found = tracker
                .changed_pull_requests(at("2026-12-24T15:37:17Z")?, &cancel)
                .await?;
            assert_eq!(numbers(&found), [1831, 1837, 1840]);
            assert_eq!(forks(&found), [Some(true), Some(false), Some(false)]);
            assert_eq!(found[0].draft, Some(false));
            assert_eq!(found[0].opened_by, Some(IssueUser::named("b12f")));
            assert_eq!(
                lists(&bin),
                [1, 2].map(|page| format!(
                    "/repos/forgejo/runner/pulls?state=all&limit=50&page={page}&sort=recentupdate"
                ))
            );
        }
        // Without a count, everything is read up to the empty page.
        let bin = Bin::new()?;
        let all = tea(&bin, &pages, None)?
            .changed_pull_requests(0, &cancel)
            .await?;
        assert_eq!((all.len(), lists(&bin).len()), (3, 3));
        // A server that does not turn pages is an error, not a loop.
        let same = tea(&bin, &[pages[0].clone(), pages[0].clone()], None)?
            .changed_pull_requests(0, &cancel)
            .await;
        assert!(
            matches!(&same, Err(IssueError::Failed(why)) if why.contains("twice")),
            "{same:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_says_unknown_when_a_branch_may_be_a_strangers() -> TestResult {
        let pages: Vec<Value> = serde_json::from_str(FORGEJO)?;
        let own = &pages[0][2];
        let with = |change: &dyn Fn(&mut Value)| {
            let mut pull = own.clone();
            change(&mut pull);
            pull
        };
        let cases = [
            with(&|_| {}),
            // The fork is deleted or hidden.
            with(&|pull| pull["head"]["repo_id"] = json!(-1)),
            // Pushed to `refs/for/`: on Forgejo, and on Gitea, which sends no flow.
            with(&|pull| pull["flow"] = json!(1)),
            with(&|pull| {
                pull["flow"] = Value::Null;
                pull["head"]["ref"] = json!("refs/pull/1840/head");
            }),
            with(&|pull| pull["head"] = Value::Null),
        ];
        let want = [Some(false), None, None, None, None];
        for (pull, want) in cases.into_iter().zip(want) {
            let bin = Bin::new()?;
            let found = tea(&bin, &[json!([pull])], Some(1))?
                .changed_pull_requests(0, &CancellationToken::new())
                .await?;
            assert_eq!(forks(&found), [want], "{pull}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn azure_gives_every_open_one_and_says_what_it_knows_of_forks() -> TestResult {
        // As `az repos pr list` prints them, newest first. Azure's own example of the answer.
        let pull = |number: u64| {
            json!({
                "pullRequestId": number, "status": "active", "title": "A new feature",
                "isDraft": number == 150, "forkSource": null,
                "sourceRefName": "refs/heads/npaulk/my_work",
                "targetRefName": "refs/heads/new_feature",
                "creationDate": format!("2026-11-01T{:02}:{:02}:31.665547+00:00", number / 60, number % 60),
                "createdBy": {"id": "d6245f20-2af8-44f4-9451-8107cb2767db",
                    "displayName": "Normal Paulk", "uniqueName": "fabrikamfiber16@hotmail.com"},
                "labels": [{"id": "1", "name": "bug"}], "reviewers": [],
                "repository": {"name": "app"},
            })
        };
        let first: Vec<Value> = (51..=150).rev().map(pull).collect();
        let mut second: Vec<Value> = (1..=50).rev().map(pull).collect();
        second[49]["forkSource"] = json!({"name": "refs/heads/x", "repository": {"name": "fork"}});
        second[48]
            .as_object_mut()
            .ok_or("an object")?
            .remove("forkSource");
        second[47]["createdBy"]["id"] = Value::Null;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$*\" in\n*'--skip 100'*) {};;\n*) {};;\nesac",
            heredoc(&json!(second).to_string()),
            heredoc(&json!(first).to_string())
        );
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", &script)?.into_os_string();
        // Opened long before, as nothing says that they did not change since.
        let found = tracker
            .changed_pull_requests(at("2027-01-01T00:00:00Z")?, &CancellationToken::new())
            .await?;
        assert_eq!(numbers(&found), (1..=150).collect::<Vec<u64>>());
        assert_eq!(
            forks(&found[..4]),
            [Some(true), None, Some(false), Some(false)]
        );
        assert_eq!(found[149].draft, Some(true));
        assert_eq!(found[0].labels, ["bug"]);
        let opener = found[0].opened_by.as_ref().ok_or("an account")?;
        assert_eq!(opener.id, "d6245f20-2af8-44f4-9451-8107cb2767db");
        // A name without an id is nobody's.
        assert_eq!(found[2].opened_by, None);
        assert_eq!(bin.calls("az").len(), 2);
        Ok(())
    }
}
