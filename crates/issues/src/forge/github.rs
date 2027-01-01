//! GitHub issues through the `gh` CLI. Every call names its repository with `--repo owner/name`, so
//! none depends on the directory it runs in; only a repository with no remote falls back to `gh`
//! reading the checkout's remote.

use std::ffi::OsString;
use std::path::PathBuf;

use ot_store::domain::{
    HideReason, Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount,
    IssueCounts, IssueFilter, IssueLabel, IssueMilestone, IssueParent, IssuePermissions, IssueSort,
    IssueState, IssueStateFilter, IssueStateReason, IssueSummary, IssueTrackerKind,
    IssueTransition, IssueType, IssueUser, LinkedPullRequest, LinkedPullRequestState, NewIssue,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::cli::{Call, issue_number, parse_json, run, run_to_exit};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, all_capabilities, checked_assignees,
    checked_comment_edit, checked_issue_update, checked_labels, checked_new_issue, comment_body,
    rfc3339,
};

/// The host `gh` talks to when `GH_HOST` is not set.
const DEFAULT_HOST: &str = "github.com";

/// The fields a listing and a summary are read from. `labels` carries each label's colour and
/// description, and `stateReason` says why a closed issue was closed (`gh` 2.40 or newer; the
/// code was checked against 2.102).
const SUMMARY_FIELDS: &str =
    "number,title,state,stateReason,assignees,labels,url,updatedAt,createdAt,author";

/// The most pages one paged GraphQL read follows, so a misbehaving host cannot loop forever.
const MAX_PAGES: usize = 100;

/// The timeline events an issue's activity is read from, and the fields of each. A macro so
/// the issue query and the follow-up page query share one text. `assignee` is a union, so each
/// member that has a `login` is named.
macro_rules! timeline_types {
    () => {
        "[CLOSED_EVENT, REOPENED_EVENT, LABELED_EVENT, UNLABELED_EVENT, ASSIGNED_EVENT, UNASSIGNED_EVENT]"
    };
}
macro_rules! timeline_nodes {
    () => {
        concat!(
            "nodes { __typename ",
            "... on ClosedEvent { actor { login } createdAt } ",
            "... on ReopenedEvent { actor { login } createdAt } ",
            "... on LabeledEvent { actor { login } createdAt label { name } } ",
            "... on UnlabeledEvent { actor { login } createdAt label { name } } ",
            "... on AssignedEvent { actor { login } createdAt assignee { ",
            "... on User { login } ... on Bot { login } ... on Mannequin { login } ",
            "... on Organization { login } } } ",
            "... on UnassignedEvent { actor { login } createdAt assignee { ",
            "... on User { login } ... on Bot { login } ... on Mannequin { login } ",
            "... on Organization { login } } } }"
        )
    };
}

/// The issue `gh issue view --json` cannot give in full: permissions, comment ids, pinned, type,
/// milestone, label colours. Comments page by `$after`; labels and assignees take one page of
/// 100, more than GitHub allows on an issue (assignees are capped at 10).
///
/// Field names were checked against the live schema (`gh api graphql` introspection) with
/// `gh` 2.102.0. `viewerCanLabel` and `viewerCanAssign` are per issue and already account for
/// archived repositories, so they decide `can_set_labels` and `can_set_assignees`; the repository's
/// `viewerPermission` decides only pinning, for which GraphQL has no viewer flag.
const ISSUE_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $number: Int!, $after: String) { ",
    "repository(owner: $owner, name: $name) { viewerPermission ",
    "issue(number: $number) { ",
    "number title state stateReason url updatedAt createdAt body ",
    "viewerCanUpdate viewerCanDelete viewerCanLabel viewerCanAssign isPinned ",
    "author { __typename login } ",
    "issueType { id name description color } ",
    "milestone { number title description dueOn } ",
    "parent { number title url } ",
    "closedByPullRequestsReferences(first: 20) { nodes { number title url state } } ",
    "timelineItems(first: 100, itemTypes: ",
    timeline_types!(),
    ") { ",
    timeline_nodes!(),
    " pageInfo { hasNextPage endCursor } } ",
    "labels(first: 100) { nodes { name color description } } ",
    "assignees(first: 100) { nodes { login name avatarUrl } } ",
    "comments(first: 100, after: $after) { ",
    "nodes { id databaseId url body createdAt isMinimized minimizedReason ",
    "viewerCanUpdate viewerCanDelete viewerCanMinimize author { login } } ",
    "pageInfo { hasNextPage endCursor } } } } }"
);

/// The rest of an issue's timeline when it runs past the first 100 events, `$after` paging.
const TIMELINE_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $number: Int!, $after: String) { ",
    "repository(owner: $owner, name: $name) { issue(number: $number) { ",
    "timelineItems(first: 100, after: $after, itemTypes: ",
    timeline_types!(),
    ") { ",
    timeline_nodes!(),
    " pageInfo { hasNextPage endCursor } } } } }"
);

/// A page of the open issues changed since `$since`, oldest opened first, so a page already read does
/// not move. `repository.issues` never holds a pull request, unlike a search or the REST listing.
const CHANGED_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $since: DateTime!, $after: String) { ",
    "repository(owner: $owner, name: $name) { hasIssuesEnabled ",
    "issues(first: 100, after: $after, states: [OPEN], filterBy: {since: $since}, ",
    "orderBy: {field: CREATED_AT, direction: ASC}) { ",
    "nodes { number title state stateReason url updatedAt createdAt ",
    "author { __typename login } ",
    "labels(first: 100) { nodes { name color description } } ",
    "assignees(first: 100) { nodes { login name avatarUrl } } } ",
    "pageInfo { hasNextPage endCursor } } } }"
);

/// The signed-in account, for counting the issues assigned to it.
const VIEWER_QUERY: &str = "query { viewer { login } }";

/// Exact issue counts in one query: `totalCount` of the open, the closed and the open assigned to
/// `$login`. All is open plus closed. Costs one rate-limit point (unlike `search { issueCount }`,
/// which draws on the stricter search limit).
const COUNTS_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $login: String!) { ",
    "repository(owner: $owner, name: $name) { hasIssuesEnabled ",
    "open: issues(states: OPEN) { totalCount } ",
    "closed: issues(states: CLOSED) { totalCount } ",
    "assigned: issues(states: OPEN, filterBy: {assignee: $login}) { totalCount } } }"
);

/// An issue's node id, which GitHub's GraphQL mutations (pin, unpin, delete, update) take; the
/// number is all a client has.
const ISSUE_ID_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $number: Int!) { ",
    "repository(owner: $owner, name: $name) { issue(number: $number) { id } } }"
);

const MINIMIZE_COMMENT: &str = concat!(
    "mutation($id: ID!, $classifier: ReportedContentClassifiers!) { ",
    "minimizeComment(input: {subjectId: $id, classifier: $classifier}) { clientMutationId } }"
);
const UNMINIMIZE_COMMENT: &str = concat!(
    "mutation($id: ID!) { ",
    "unminimizeComment(input: {subjectId: $id}) { clientMutationId } }"
);
const PIN_ISSUE: &str =
    "mutation($id: ID!) { pinIssue(input: {issueId: $id}) { clientMutationId } }";
const UNPIN_ISSUE: &str =
    "mutation($id: ID!) { unpinIssue(input: {issueId: $id}) { clientMutationId } }";
const DELETE_ISSUE: &str =
    "mutation($id: ID!) { deleteIssue(input: {issueId: $id}) { clientMutationId } }";
/// `$typeId` is sent as JSON `null` to clear the type.
const SET_ISSUE_TYPE: &str = concat!(
    "mutation($id: ID!, $typeId: ID) { ",
    "updateIssue(input: {id: $id, issueTypeId: $typeId}) { clientMutationId } }"
);

/// The repository's labels, `$after` paging.
const LABELS_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $after: String) { ",
    "repository(owner: $owner, name: $name) { ",
    "labels(first: 100, after: $after, orderBy: {field: NAME, direction: ASC}) { ",
    "nodes { name color description } pageInfo { hasNextPage endCursor } } } }"
);

/// The people an issue in the repository can be assigned to, `$after` paging.
const ASSIGNABLE_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $after: String) { ",
    "repository(owner: $owner, name: $name) { ",
    "assignableUsers(first: 100, after: $after) { ",
    "nodes { login name avatarUrl } pageInfo { hasNextPage endCursor } } } }"
);

/// The repository's open milestones, soonest due first, `$after` paging.
const MILESTONES_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $after: String) { ",
    "repository(owner: $owner, name: $name) { ",
    "milestones(first: 100, after: $after, states: OPEN, ",
    "orderBy: {field: DUE_DATE, direction: ASC}) { ",
    "nodes { number title description dueOn } pageInfo { hasNextPage endCursor } } } }"
);

/// The owner's issue types (an organisation's; a user-owned repository has none), `$after` paging.
const TYPES_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $after: String) { ",
    "repository(owner: $owner, name: $name) { ",
    "issueTypes(first: 100, after: $after) { ",
    "nodes { id name description color isEnabled } pageInfo { hasNextPage endCursor } } } }"
);

/// The comment ids this adapter hands out are `"<databaseId>:<nodeId>"`, for example
/// `7403093578:IC_kwDOWBAGr88AAAABuUI-Sg`: GitHub's REST comment endpoints (edit, delete) take
/// the numeric `databaseId`, its GraphQL mutations (minimize, unminimize, and the GraphQL
/// edit and delete as well) take the opaque node id, and neither can be computed from the
/// other without a request. Carrying both in the one domain id lets each write pick the form it
/// needs with [`split_comment_id`]. A comment whose `databaseId` GitHub did not report is just
/// the node id.
fn comment_id(database_id: Option<u64>, node_id: &str) -> String {
    match database_id {
        Some(database_id) => format!("{database_id}:{node_id}"),
        None => node_id.to_owned(),
    }
}

/// The `(databaseId, nodeId)` a comment id from [`comment_id`] carries; the first is `None` for
/// an id that has no numeric part. For the write operations.
pub(crate) fn split_comment_id(id: &str) -> (Option<u64>, &str) {
    match id.split_once(':') {
        Some((database_id, node_id)) => match database_id.parse() {
            Ok(database_id) => (Some(database_id), node_id),
            Err(_) => (None, id),
        },
        None => (None, id),
    }
}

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

    pub(super) async fn gh(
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
        let mut issues = if filter.query.trim().is_empty() {
            self.list_graphql(filter, cancel).await?
        } else {
            // Free text needs GitHub's search; a `sort:` qualifier orders it.
            let args = list_args(filter);
            let argv: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = self.gh(&argv, None, cancel).await?;
            parse_list(&out)?
        };
        issues.retain(|issue| filter.admits(issue));
        issues.truncate(filter.capped_limit());
        Ok(issues)
    }

    /// One `gh api graphql` call: the query as a `-f` field, the repository's owner and name as
    /// string variables (`-f`, so a repository called `123` or `true` is not read as a number or a
    /// boolean), `number` as an integer (`-F`) and the page cursor. `gh api` takes no `--repo`; a
    /// tracker built without one names the checkout's repository with `gh`'s `{owner}` and `{repo}`
    /// placeholders, which `-F` fills in.
    async fn graphql(
        &self,
        query: &str,
        number: Option<u64>,
        after: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        self.graphql_with(query, number, after, &[], cancel).await
    }

    /// [`Self::graphql`] with more string variables, each a `-f name=value`.
    pub(super) async fn graphql_with(
        &self,
        query: &str,
        number: Option<u64>,
        after: Option<&str>,
        extra: &[(&str, &str)],
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let host = self.gh_host();
        let env: Vec<(&str, &str)> = host.map(|host| ("GH_HOST", host)).into_iter().collect();
        let query_field = format!("query={query}");
        let mut args: Vec<String> = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            query_field,
        ];
        match self.repo.as_deref().and_then(|repo| repo.split_once('/')) {
            Some((owner, name)) => {
                args.extend(["-f".to_owned(), format!("owner={owner}")]);
                args.extend(["-f".to_owned(), format!("name={name}")]);
            }
            None => {
                args.extend(["-F".to_owned(), "owner={owner}".to_owned()]);
                args.extend(["-F".to_owned(), "name={repo}".to_owned()]);
            }
        }
        if let Some(number) = number {
            args.extend(["-F".to_owned(), format!("number={number}")]);
        }
        if let Some(after) = after {
            args.extend(["-f".to_owned(), format!("after={after}")]);
        }
        for (name, value) in extra {
            args.extend(["-f".to_owned(), format!("{name}={value}")]);
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let call = Call {
            program: &self.gh,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &argv,
            env: &env,
            stdin: None,
        };
        run(&call, cancel).await
    }

    /// Every node of one of the repository's connections, followed page by page to the end.
    async fn collect<T>(
        &self,
        query: &str,
        connection: fn(GqlRepo) -> Option<Connection<T>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<T>, IssueError> {
        let mut all = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let out = self.graphql(query, None, after.as_deref(), cancel).await?;
            let Some(page) = parse_repository(&out)?.and_then(connection) else {
                break;
            };
            all.extend(page.nodes.into_iter().flatten());
            match page.page_info {
                Some(PageInfo {
                    has_next_page: true,
                    end_cursor: Some(cursor),
                }) => after = Some(cursor),
                _ => break,
            }
        }
        Ok(all)
    }

    async fn do_get(&self, key: &str, cancel: &CancellationToken) -> Result<Issue, IssueError> {
        let number = issue_number(key)?;
        let mut issue: Option<GqlIssue> = None;
        let mut viewer_permission: Option<String> = None;
        let mut comments: Vec<GqlComment> = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let out = self
                .graphql(ISSUE_QUERY, Some(number), after.as_deref(), cancel)
                .await
                .map_err(|err| not_found_as(err, key))?;
            let Some(repository) = parse_repository(&out)? else {
                return Err(IssueError::NotFound(key.to_owned()));
            };
            let Some(mut page) = repository.issue else {
                return Err(IssueError::NotFound(key.to_owned()));
            };
            let connection = page.comments.take().unwrap_or_default();
            comments.extend(connection.nodes.into_iter().flatten());
            let next = match connection.page_info {
                Some(PageInfo {
                    has_next_page: true,
                    end_cursor: Some(cursor),
                }) => Some(cursor),
                _ => None,
            };
            if issue.is_none() {
                viewer_permission = repository.viewer_permission;
                // The timeline, parent and pull requests come with the first page; later pages
                // only carry more comments.
                issue = Some(page);
            }
            match next {
                Some(cursor) => after = Some(cursor),
                None => break,
            }
        }
        let mut issue = issue.ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
        let mut timeline: Vec<GqlTimelineItem> = Vec::new();
        let mut first = issue.timeline_items.take().unwrap_or_default();
        timeline.extend(first.nodes.drain(..).flatten());
        let mut next = next_cursor(first.page_info);
        for _ in 0..MAX_PAGES {
            let Some(cursor) = next.take() else { break };
            let out = self
                .graphql(TIMELINE_QUERY, Some(number), Some(&cursor), cancel)
                .await?;
            let Some(mut page) = parse_repository(&out)?
                .and_then(|repository| repository.issue)
                .and_then(|issue| issue.timeline_items)
            else {
                break;
            };
            timeline.extend(page.nodes.drain(..).flatten());
            next = next_cursor(page.page_info);
        }
        Ok(issue.into_issue(viewer_permission.as_deref(), comments, timeline))
    }

    /// The refusal `gh issue list` gives a repository with issues turned off, so the listing reads
    /// the same whichever path served it.
    fn issues_disabled(&self) -> IssueError {
        let repo = self.repo.as_deref().unwrap_or("this");
        IssueError::Invalid(format!(
            "gh issue list failed: the '{repo}' repository has disabled issues"
        ))
    }

    /// The signed-in account's login.
    async fn viewer_login(&self, cancel: &CancellationToken) -> Result<String, IssueError> {
        let out = self.graphql(VIEWER_QUERY, None, None, cancel).await?;
        let viewer: ViewerEnvelope = parse_json("gh", &out)?;
        viewer
            .data
            .and_then(|data| data.viewer)
            .and_then(|viewer| viewer.login)
            .ok_or_else(|| IssueError::Unavailable("Not signed in: run `gh auth login`".to_owned()))
    }

    /// A listing without free text, straight from `repository.issues`: the database's own
    /// `orderBy` (no search index, so a just-created issue is there, and the ordinary rate
    /// limit). Pages of at most 100 until `filter`'s limit.
    async fn list_graphql(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueSummary>, IssueError> {
        let assignee = match filter.assignee() {
            Some("@me") => Some(self.viewer_login(cancel).await?),
            Some(login) => Some(login.to_owned()),
            None => None,
        };
        let limit = filter.capped_limit();
        let mut issues: Vec<IssueSummary> = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let want = (limit - issues.len()).clamp(1, 100);
            let query = list_query(filter, assignee.as_deref(), want);
            let out = self.graphql(&query, None, after.as_deref(), cancel).await?;
            let repository = parse_repository(&out)?;
            if repository
                .as_ref()
                .and_then(|repository| repository.has_issues_enabled)
                == Some(false)
            {
                return Err(self.issues_disabled());
            }
            let Some(page) = repository.and_then(|repository| repository.issues) else {
                break;
            };
            issues.extend(
                page.nodes
                    .into_iter()
                    .flatten()
                    .map(|mut issue| issue.take_summary()),
            );
            match next_cursor(page.page_info) {
                Some(cursor) if issues.len() < limit => after = Some(cursor),
                _ => break,
            }
        }
        Ok(issues)
    }

    async fn do_changed_since(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<ChangedIssues, IssueError> {
        let since = rfc3339(since)?;
        let mut issues: Vec<IssueSummary> = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let out = self
                .graphql_with(
                    CHANGED_QUERY,
                    None,
                    after.as_deref(),
                    &[("since", &since)],
                    cancel,
                )
                .await?;
            let repository = parse_repository(&out)?
                .ok_or_else(|| IssueError::Failed("gh did not return the repository".to_owned()))?;
            if repository.has_issues_enabled == Some(false) {
                return Err(self.issues_disabled());
            }
            let page = repository
                .issues
                .ok_or_else(|| IssueError::Failed("gh did not return the issues".to_owned()))?;
            issues.extend(
                page.nodes
                    .into_iter()
                    .flatten()
                    .map(|mut issue| issue.take_summary()),
            );
            let next = next_cursor(page.page_info);
            if next.is_none() {
                return Ok(ChangedIssues::new(issues));
            }
            if next == after {
                return Err(IssueError::Failed("gh sent the same page twice".to_owned()));
            }
            after = next;
        }
    }

    /// The tabs' exact counts: the signed-in login first, then one counts query.
    async fn do_counts(&self, cancel: &CancellationToken) -> Result<IssueCounts, IssueError> {
        let out = self.graphql(VIEWER_QUERY, None, None, cancel).await?;
        let login: ViewerEnvelope = parse_json("gh", &out)?;
        let login = login
            .data
            .and_then(|data| data.viewer)
            .and_then(|viewer| viewer.login)
            .ok_or_else(|| {
                IssueError::Unavailable("Not signed in: run `gh auth login`".to_owned())
            })?;
        let out = self
            .graphql_with(COUNTS_QUERY, None, None, &[("login", &login)], cancel)
            .await?;
        let repository = parse_repository(&out)?
            .ok_or_else(|| IssueError::Failed("gh did not return the repository".to_owned()))?;
        // Issues turned off: no tab has a number, rather than a misleading zero.
        if repository.has_issues_enabled == Some(false) {
            return Ok(IssueCounts::default());
        }
        let total = |connection: Option<TotalCount>| connection.map(|c| c.total_count);
        let open = total(repository.open);
        let closed = total(repository.closed);
        Ok(IssueCounts {
            open: open.map(IssueCount::exact),
            assigned: total(repository.assigned).map(IssueCount::exact),
            closed: closed.map(IssueCount::exact),
            all: open
                .zip(closed)
                .map(|(open, closed)| IssueCount::exact(open + closed)),
        })
    }

    async fn do_labels(&self, cancel: &CancellationToken) -> Result<Vec<IssueLabel>, IssueError> {
        let labels = self
            .collect(LABELS_QUERY, |repo| repo.labels, cancel)
            .await?;
        Ok(labels.into_iter().map(Label::into_label).collect())
    }

    async fn do_assignable_users(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueUser>, IssueError> {
        let users = self
            .collect(ASSIGNABLE_QUERY, |repo| repo.assignable_users, cancel)
            .await?;
        Ok(users.into_iter().map(GqlUser::into_user).collect())
    }

    async fn do_milestones(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueMilestone>, IssueError> {
        let milestones = self
            .collect(MILESTONES_QUERY, |repo| repo.milestones, cancel)
            .await?;
        Ok(milestones
            .into_iter()
            .map(GqlMilestone::into_milestone)
            .collect())
    }

    /// The organisation's issue types. A user-owned repository has none, and a token that may not
    /// read them (GitHub answers "does not have permission to retrieve issueType information")
    /// or a host without the field is the same as none: empty, not an error.
    async fn do_types(&self, cancel: &CancellationToken) -> Result<Vec<IssueType>, IssueError> {
        match self
            .collect(TYPES_QUERY, |repo| repo.issue_types, cancel)
            .await
        {
            Ok(types) => Ok(types
                .into_iter()
                .filter(|kind| kind.is_enabled != Some(false))
                .map(GqlType::into_type)
                .collect()),
            Err(IssueError::Failed(why)) if issue_types_unavailable(&why) => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }

    /// `repos/owner/name`, or with the `{owner}`/`{repo}` placeholders `gh api` fills from the
    /// checkout's remote when the tracker has no repository name.
    pub(super) fn repo_path(&self) -> String {
        match self.repo.as_deref().and_then(|repo| repo.split_once('/')) {
            Some((owner, name)) => format!("repos/{owner}/{name}"),
            None => "repos/{owner}/{repo}".to_owned(),
        }
    }

    /// One `gh api` call with a JSON body on stdin (`--input -`), so nothing a person wrote is
    /// ever an argument.
    pub(super) async fn api(
        &self,
        args: &[&str],
        body: Option<&Value>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let host = self.gh_host();
        let env: Vec<(&str, &str)> = host.map(|host| ("GH_HOST", host)).into_iter().collect();
        let mut argv: Vec<&str> = vec!["api"];
        argv.extend_from_slice(args);
        let text = body.map(Value::to_string);
        if text.is_some() {
            argv.extend(["--input", "-"]);
        }
        let call = Call {
            program: &self.gh,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &argv,
            env: &env,
            stdin: text.as_deref(),
        };
        run(&call, cancel).await
    }

    /// A REST call under the repository: `PATCH`/`DELETE` of `tail` (for example `issues/7`),
    /// carrying `body` as JSON on stdin.
    pub(super) async fn rest(
        &self,
        method: &str,
        tail: &str,
        body: Option<&Value>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let path = format!("{}/{tail}", self.repo_path());
        self.api(&["--method", method, &path], body, cancel).await
    }

    /// A GraphQL mutation, its query and variables as JSON on stdin.
    pub(super) async fn mutate(
        &self,
        query: &str,
        variables: Value,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let body = json!({ "query": query, "variables": variables });
        self.api(&["graphql"], Some(&body), cancel)
            .await
            .map(|_| ())
    }

    /// A GraphQL query over parts that may fail alone (a repository the account cannot see), its
    /// variables as JSON on stdin so nothing a person wrote is an argument. `gh` exits non-zero
    /// when any part failed; the answer, `errors` included, is still returned as long as it holds
    /// some data.
    pub(super) async fn graphql_partial(
        &self,
        query: &str,
        variables: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let host = self.gh_host();
        let env: Vec<(&str, &str)> = host.map(|host| ("GH_HOST", host)).into_iter().collect();
        let body = json!({ "query": query, "variables": variables }).to_string();
        let call = Call {
            program: &self.gh,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &["api", "graphql", "--input", "-"],
            env: &env,
            stdin: Some(&body),
        };
        let ran = run_to_exit(&call, cancel).await?;
        let Some(err) = ran.failed else {
            return parse_json("gh", &ran.stdout);
        };
        serde_json::from_str::<Value>(&ran.stdout)
            .ok()
            .filter(|answer| answer.get("data").is_some_and(Value::is_object))
            .ok_or(err)
    }

    /// The node id of issue `number`.
    async fn issue_node_id(
        &self,
        number: u64,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let out = self
            .graphql(ISSUE_ID_QUERY, Some(number), None, cancel)
            .await
            .map_err(|err| not_found_as(err, key))?;
        let value: Value = parse_json("gh", &out)?;
        value
            .pointer("/data/repository/issue/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| IssueError::NotFound(key.to_owned()))
    }

    /// The comment `id` from issue `key`'s fresh read.
    async fn read_comment(
        &self,
        key: &str,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        let issue = self.do_get(key, cancel).await?;
        let (database_id, node_id) = split_comment_id(id);
        issue
            .comments
            .into_iter()
            .find(|comment| {
                comment.id == id || {
                    let (found_database, found_node) = split_comment_id(&comment.id);
                    found_node == node_id
                        || (database_id.is_some() && found_database == database_id)
                }
            })
            .ok_or_else(|| IssueError::NotFound(format!("{key} (comment {id})")))
    }

    async fn do_update(
        &self,
        key: &str,
        title: Option<&str>,
        body: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let number = issue_number(key)?;
        let (title, body) = checked_issue_update(title, body)?;
        let mut fields = serde_json::Map::new();
        if let Some(title) = title {
            fields.insert("title".to_owned(), Value::String(title));
        }
        if let Some(body) = body {
            fields.insert("body".to_owned(), Value::String(body));
        }
        self.rest(
            "PATCH",
            &format!("issues/{number}"),
            Some(&Value::Object(fields)),
            cancel,
        )
        .await
        .map_err(|err| write_error(err, key, "edit this issue"))?;
        self.do_get(key, cancel).await
    }

    async fn do_update_comment(
        &self,
        key: &str,
        id: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        issue_number(key)?;
        let body = checked_comment_edit(body)?;
        let database_id = rest_comment_id(id)?;
        self.rest(
            "PATCH",
            &format!("issues/comments/{database_id}"),
            Some(&json!({ "body": body })),
            cancel,
        )
        .await
        .map_err(|err| write_error(err, &format!("{key} (comment {id})"), "edit this comment"))?;
        self.read_comment(key, id, cancel).await
    }

    async fn do_delete_comment(
        &self,
        key: &str,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        issue_number(key)?;
        let database_id = rest_comment_id(id)?;
        self.rest(
            "DELETE",
            &format!("issues/comments/{database_id}"),
            None,
            cancel,
        )
        .await
        .map(|_| ())
        .map_err(|err| write_error(err, &format!("{key} (comment {id})"), "delete this comment"))
    }

    async fn do_hide_comment(
        &self,
        key: &str,
        id: &str,
        reason: HideReason,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        issue_number(key)?;
        let (_, node_id) = split_comment_id(id);
        self.mutate(
            MINIMIZE_COMMENT,
            json!({ "id": node_id, "classifier": classifier(reason) }),
            cancel,
        )
        .await
        .map_err(|err| write_error(err, &format!("{key} (comment {id})"), "hide this comment"))?;
        self.read_comment(key, id, cancel).await
    }

    async fn do_unhide_comment(
        &self,
        key: &str,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        issue_number(key)?;
        let (_, node_id) = split_comment_id(id);
        self.mutate(UNMINIMIZE_COMMENT, json!({ "id": node_id }), cancel)
            .await
            .map_err(|err| {
                write_error(err, &format!("{key} (comment {id})"), "show this comment")
            })?;
        self.read_comment(key, id, cancel).await
    }

    async fn do_pin(
        &self,
        key: &str,
        pinned: bool,
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let number = issue_number(key)?;
        let id = self.issue_node_id(number, key, cancel).await?;
        let (query, action) = if pinned {
            (PIN_ISSUE, "pin issues")
        } else {
            (UNPIN_ISSUE, "unpin issues")
        };
        self.mutate(query, json!({ "id": id }), cancel)
            .await
            .map_err(|err| write_error(err, key, action))?;
        self.do_get(key, cancel).await
    }

    async fn do_delete(&self, key: &str, cancel: &CancellationToken) -> Result<(), IssueError> {
        let number = issue_number(key)?;
        let id = self.issue_node_id(number, key, cancel).await?;
        self.mutate(DELETE_ISSUE, json!({ "id": id }), cancel)
            .await
            .map_err(|err| write_error(err, key, "delete this issue"))
    }

    /// Diff `wanted` against the issue's current set and run one `gh issue edit` for the
    /// difference; none when nothing changed.
    async fn do_set_assignees(
        &self,
        key: &str,
        assignees: &[String],
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let number = issue_number(key)?.to_string();
        let mut wanted =
            checked_assignees(assignees, self.capabilities(), IssueTrackerKind::GitHub)?;
        // `@me` is the signed-in login; the diff below compares logins.
        if wanted.iter().any(|who| who == "@me") {
            let out = self.api(&["user", "--jq", ".login"], None, cancel).await?;
            let me = out.trim().to_owned();
            if me.is_empty() {
                return Err(IssueError::Failed(
                    "gh did not say who is signed in".to_owned(),
                ));
            }
            for who in &mut wanted {
                if who == "@me" {
                    who.clone_from(&me);
                }
            }
            wanted.dedup();
        }
        let current = self.do_get(key, cancel).await?;
        let have: Vec<String> = current
            .summary
            .assignees
            .iter()
            .map(|user| user.id.clone())
            .collect();
        let (add, remove) = diff(&have, &wanted);
        if add.is_empty() && remove.is_empty() {
            return Ok(current);
        }
        let mut args: Vec<&str> = vec!["issue", "edit", &number];
        for login in &add {
            args.extend(["--add-assignee", login]);
        }
        for login in &remove {
            args.extend(["--remove-assignee", login]);
        }
        self.gh(&args, None, cancel)
            .await
            .map_err(|err| write_error(err, key, "change assignees"))?;
        self.do_get(key, cancel).await
    }

    async fn do_set_labels(
        &self,
        key: &str,
        labels: &[String],
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let number = issue_number(key)?.to_string();
        let wanted = checked_labels(labels);
        let current = self.do_get(key, cancel).await?;
        let have: Vec<String> = current
            .summary
            .labels
            .iter()
            .map(|label| label.name.clone())
            .collect();
        let (add, remove) = diff(&have, &wanted);
        if add.is_empty() && remove.is_empty() {
            return Ok(current);
        }
        let mut args: Vec<&str> = vec!["issue", "edit", &number];
        for name in &add {
            args.extend(["--add-label", name]);
        }
        for name in &remove {
            args.extend(["--remove-label", name]);
        }
        self.gh(&args, None, cancel)
            .await
            .map_err(|err| write_error(err, key, "change labels"))?;
        self.do_get(key, cancel).await
    }

    async fn do_set_type(
        &self,
        key: &str,
        type_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let number = issue_number(key)?;
        let type_id = type_id.map(str::trim).filter(|id| !id.is_empty());
        let id = self.issue_node_id(number, key, cancel).await?;
        self.mutate(
            SET_ISSUE_TYPE,
            json!({ "id": id, "typeId": type_id }),
            cancel,
        )
        .await
        .map_err(|err| write_error(err, key, "change the issue type"))?;
        self.do_get(key, cancel).await
    }

    /// The milestone's number is its domain id, and the REST API takes the number (`null`
    /// clears it), so no title has to be looked up or put in an argument.
    async fn do_set_milestone(
        &self,
        key: &str,
        milestone_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Issue, IssueError> {
        let number = issue_number(key)?;
        let milestone = milestone_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| {
                id.parse::<u64>()
                    .map_err(|_| IssueError::Invalid(format!("{id:?} is not a milestone number")))
            })
            .transpose()?;
        self.rest(
            "PATCH",
            &format!("issues/{number}"),
            Some(&json!({ "milestone": milestone })),
            cancel,
        )
        .await
        .map_err(|err| write_error(err, key, "change the milestone"))?;
        self.do_get(key, cancel).await
    }

    /// Close with a reason through `gh issue close`: `--reason completed|"not planned"`, or
    /// `--duplicate-of <number>` (`gh` 2.102 has it; a duplicate with no original is
    /// `--reason duplicate`).
    async fn do_transition_with(
        &self,
        key: &str,
        transition: &str,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let number = issue_number(key)?;
        if transition != "close" {
            return Err(IssueError::Invalid(
                "only closing an issue takes a reason".to_owned(),
            ));
        }
        if duplicate_of.is_some() && reason != Some(IssueStateReason::Duplicate) {
            return Err(IssueError::Invalid(
                "a duplicate-of issue needs the duplicate reason".to_owned(),
            ));
        }
        let original: Option<String> = duplicate_of
            .map(|original| {
                let original_number = issue_number(original).map_err(|_| {
                    IssueError::Invalid(format!("{original:?} is not an issue number"))
                })?;
                if original_number == number {
                    return Err(IssueError::Invalid(
                        "an issue cannot duplicate itself".to_owned(),
                    ));
                }
                Ok(original_number.to_string())
            })
            .transpose()?;
        let current = self.view_summary(number, cancel).await?;
        if !current.state.category.is_open() {
            return Err(IssueError::Invalid(format!(
                "issue #{number} is {}; it cannot be closed",
                current.state.name.to_lowercase()
            )));
        }
        let number_text = number.to_string();
        let mut args: Vec<&str> = vec!["issue", "close", &number_text];
        match (reason, original.as_deref()) {
            (_, Some(original)) => args.extend(["--duplicate-of", original]),
            (Some(IssueStateReason::Completed), None) => args.extend(["--reason", "completed"]),
            (Some(IssueStateReason::NotPlanned), None) => {
                args.extend(["--reason", "not planned"]);
            }
            (Some(IssueStateReason::Duplicate), None) => args.extend(["--reason", "duplicate"]),
            (None, None) => {}
        }
        self.gh(&args, None, cancel).await.map_err(|err| {
            match (
                write_error(err, key, "close this issue"),
                original.as_deref(),
            ) {
                // The issue was read a moment ago, so a "not found" is the original.
                (IssueError::NotFound(_), Some(original)) => {
                    IssueError::NotFound(original.to_owned())
                }
                // `gh` refuses a pull request as the original, then prints its usage.
                (IssueError::Failed(why), Some(original))
                    if why.contains("must reference an issue") =>
                {
                    IssueError::Invalid(format!(
                        "#{original} is a pull request, not an issue, so it cannot be the original"
                    ))
                }
                (other, _) => other,
            }
        })?;
        self.view_summary(number, cancel).await
    }

    async fn do_comment(
        &self,
        key: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        let number = issue_number(key)?.to_string();
        let body = comment_body(body)?;
        let out = self
            .gh(
                &["issue", "comment", &number, "--body-file", "-"],
                Some(body),
                cancel,
            )
            .await?;
        // `gh` prints only the comment's URL. Read the comment back by the id in it, so it
        // carries the id, link and permissions its menu needs; the comment is posted either way,
        // so a failed read falls back to what is known.
        let posted = IssueComment {
            body: body.to_owned(),
            ..IssueComment::default()
        };
        let Some(database_id) = comment_id_from_url(&out) else {
            return Ok(posted);
        };
        Ok(self
            .read_comment(key, &format!("{database_id}:"), cancel)
            .await
            .unwrap_or(posted))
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

    fn capabilities(&self) -> IssueCapabilities {
        capabilities()
    }

    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(self.do_counts(cancel))
    }

    fn labels<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueLabel>, IssueError>> {
        Box::pin(self.do_labels(cancel))
    }

    fn assignable_users<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueUser>, IssueError>> {
        Box::pin(self.do_assignable_users(cancel))
    }

    fn milestones<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueMilestone>, IssueError>> {
        Box::pin(self.do_milestones(cancel))
    }

    fn types<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueType>, IssueError>> {
        Box::pin(self.do_types(cancel))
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
        Box::pin(async move { self.viewer_login(cancel).await.map(IssueUser::named) })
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

    fn transition_with<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        if reason.is_none() && duplicate_of.is_none() {
            return self.transition(key, transition, cancel);
        }
        Box::pin(self.do_transition_with(key, transition, reason, duplicate_of, cancel))
    }

    fn update<'a>(
        &'a self,
        key: &'a str,
        title: Option<&'a str>,
        body: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_update(key, title, body, cancel))
    }

    fn update_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(self.do_update_comment(key, comment_id, body, cancel))
    }

    fn delete_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(self.do_delete_comment(key, comment_id, cancel))
    }

    fn hide_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        reason: HideReason,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(self.do_hide_comment(key, comment_id, reason, cancel))
    }

    fn unhide_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(self.do_unhide_comment(key, comment_id, cancel))
    }

    fn pin<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_pin(key, true, cancel))
    }

    fn unpin<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_pin(key, false, cancel))
    }

    fn delete<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(self.do_delete(key, cancel))
    }

    fn set_assignees<'a>(
        &'a self,
        key: &'a str,
        assignees: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_set_assignees(key, assignees, cancel))
    }

    fn set_labels<'a>(
        &'a self,
        key: &'a str,
        labels: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_set_labels(key, labels, cancel))
    }

    fn set_type<'a>(
        &'a self,
        key: &'a str,
        type_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_set_type(key, type_id, cancel))
    }

    fn set_milestone<'a>(
        &'a self,
        key: &'a str,
        milestone_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.do_set_milestone(key, milestone_id, cancel))
    }
}

/// What GitHub supports: everything but priority, cycle, estimate and project (GitHub's
/// Projects hang off the repository, not the issue's fields this adapter reads).
fn capabilities() -> IssueCapabilities {
    IssueCapabilities {
        priority: false,
        set_priority: false,
        project: false,
        cycle: false,
        estimate: false,
        ..all_capabilities()
    }
}

/// The cursor of the next page, if there is one.
fn next_cursor(page_info: Option<PageInfo>) -> Option<String> {
    match page_info {
        Some(PageInfo {
            has_next_page: true,
            end_cursor: Some(cursor),
        }) => Some(cursor),
        _ => None,
    }
}

/// The GraphQL listing of `filter` (no free text), `want` issues a page. Labels and the
/// assignee are inlined as JSON strings, which are valid GraphQL strings; `$after` pages.
fn list_query(filter: &IssueFilter, assignee: Option<&str>, want: usize) -> String {
    let states = match filter.state {
        IssueStateFilter::Open => "states: [OPEN], ",
        IssueStateFilter::Closed => "states: [CLOSED], ",
        IssueStateFilter::All => "",
    };
    let labels: Vec<&str> = filter
        .labels
        .iter()
        .map(|label| label.trim())
        .filter(|label| !label.is_empty())
        .collect();
    let labels = if labels.is_empty() {
        String::new()
    } else {
        format!("labels: {}, ", json!(labels))
    };
    let by_assignee = assignee
        .map(|login| format!("filterBy: {{assignee: {}}}, ", json!(login)))
        .unwrap_or_default();
    let field = match filter.sort {
        IssueSort::Created => "CREATED_AT",
        IssueSort::Updated | IssueSort::Priority => "UPDATED_AT",
    };
    format!(
        "query($owner: String!, $name: String!, $after: String) {{ \
         repository(owner: $owner, name: $name) {{ hasIssuesEnabled \
         issues(first: {want}, after: $after, {states}{labels}{by_assignee}\
         orderBy: {{field: {field}, direction: DESC}}) {{ \
         nodes {{ number title state stateReason url updatedAt createdAt \
         author {{ __typename login }} \
         labels(first: 100) {{ nodes {{ name color description }} }} \
         assignees(first: 100) {{ nodes {{ login name avatarUrl }} }} }} \
         pageInfo {{ hasNextPage endCursor }} }} }} }}"
    )
}

/// The argv of `gh issue list` for `filter`: a free-text search only.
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
    // A search lists by relevance; a `sort:` qualifier orders it. Priority falls back to
    // updated: GitHub has none.
    let query = filter.query.trim();
    let sort = match filter.sort {
        IssueSort::Updated | IssueSort::Priority => "sort:updated-desc",
        IssueSort::Created => "sort:created-desc",
    };
    let search = (!query.is_empty()).then(|| format!("{query} {sort}"));
    if let Some(search) = search {
        args.push("--search".to_owned());
        args.push(search);
    }
    args
}

/// The numeric id the REST comment endpoints take, from a comment id of this adapter.
fn rest_comment_id(id: &str) -> Result<u64, IssueError> {
    split_comment_id(id).0.ok_or_else(|| {
        IssueError::Invalid(format!(
            "comment {id} has no numeric id, so GitHub's API cannot address it; reload the issue"
        ))
    })
}

/// GitHub's classifier for a hide reason.
fn classifier(reason: HideReason) -> &'static str {
    match reason {
        HideReason::Spam => "SPAM",
        HideReason::Abuse => "ABUSE",
        HideReason::OffTopic => "OFF_TOPIC",
        HideReason::Outdated => "OUTDATED",
        HideReason::Duplicate => "DUPLICATE",
        HideReason::Resolved => "RESOLVED",
    }
}

/// What to add and what to remove to turn `have` into `wanted`, comparing case-insensitively
/// (GitHub treats logins and label names so). Added names keep the wanted spelling and removed
/// ones the current spelling.
fn diff(have: &[String], wanted: &[String]) -> (Vec<String>, Vec<String>) {
    let same = |a: &String, b: &String| a.eq_ignore_ascii_case(b);
    let add = wanted
        .iter()
        .filter(|name| !have.iter().any(|current| same(current, name)))
        .cloned()
        .collect();
    let remove = have
        .iter()
        .filter(|name| !wanted.iter().any(|want| same(want, name)))
        .cloned()
        .collect();
    (add, remove)
}

/// A failed write as something a person can act on. `subject` names what was being changed (an
/// issue key) and `action` what was attempted ("edit this issue"). The runner reports any 404 as
/// [`IssueError::NotFound`]; a 404 that names a label, a milestone or a person is the request's
/// fault, not a missing issue, and says so as [`IssueError::Invalid`].
fn write_error(err: IssueError, subject: &str, action: &str) -> IssueError {
    match err {
        IssueError::NotFound(why) => {
            let lower = why.to_lowercase();
            if lower.contains("could not resolve to an issue") || !names_a_value(&lower) {
                return IssueError::NotFound(subject.to_owned());
            }
            IssueError::Invalid(clean_gh_message(&why))
        }
        IssueError::Failed(why) => {
            let lower = why.to_lowercase();
            if permission_denied(&lower) {
                return IssueError::Failed(format!(
                    "You do not have permission to {action} here: GitHub needs a role with \
                     that permission on this repository. GitHub said: {}",
                    clean_gh_message(&why)
                ));
            }
            if lower.contains("could not resolve to a") {
                return IssueError::NotFound(subject.to_owned());
            }
            if names_a_value(&lower) && (lower.contains("not found") || lower.contains("invalid")) {
                return IssueError::Invalid(clean_gh_message(&why));
            }
            IssueError::Failed(why)
        }
        other => other,
    }
}

/// Whether a lower-cased `gh` message is about a label, milestone or person rather than the issue.
fn names_a_value(lower: &str) -> bool {
    ["label", "milestone", "assign", "user"]
        .iter()
        .any(|word| lower.contains(word))
}

/// Whether a lower-cased `gh` failure is GitHub refusing the signed-in account.
fn permission_denied(lower: &str) -> bool {
    [
        "403",
        "resource not accessible",
        "must have",
        "does not have permission",
        "do not have permission",
        "not permitted",
        "forbidden",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// The message after the `gh <args> failed: ` prefix the runner adds.
fn clean_gh_message(why: &str) -> String {
    let message = why.split_once(" failed: ").map_or(why, |(_, rest)| rest);
    message.trim().trim_start_matches("gh:").trim().to_owned()
}

/// The comment's database id in the URL `gh issue comment` prints (`…#issuecomment-123`).
fn comment_id_from_url(out: &str) -> Option<u64> {
    out.lines()
        .rev()
        .find_map(|line| {
            line.trim()
                .rsplit_once("#issuecomment-")?
                .1
                .parse::<u64>()
                .ok()
        })
        .filter(|id| *id > 0)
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
    /// What an author is (`User`, `Bot`, …), where the query asks.
    #[serde(rename = "__typename", default)]
    kind: Option<String>,
    #[serde(default)]
    login: Option<String>,
    /// Only `gh issue list` and `view` assignees carry it.
    #[serde(default)]
    name: Option<String>,
}

impl Login {
    /// An issue's author. An app is `app/<name>`, as `gh` prints it and as pull requests list it, so
    /// it is never taken for a person of that name.
    fn into_author(self) -> Option<IssueUser> {
        let bot = self.kind.as_deref() == Some("Bot");
        let login = non_blank(self.login)?;
        Some(IssueUser {
            name: non_blank(self.name),
            ..IssueUser::named(if bot { format!("app/{login}") } else { login })
        })
    }
}

#[derive(Deserialize)]
struct Label {
    name: String,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

impl Label {
    fn into_label(self) -> IssueLabel {
        label(self.name, self.color, self.description)
    }
}

#[derive(Deserialize)]
struct RawSummary {
    number: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(rename = "stateReason", default)]
    state_reason: Option<String>,
    #[serde(default)]
    assignees: Option<Vec<Login>>,
    #[serde(default)]
    labels: Option<Vec<Label>>,
    #[serde(default)]
    url: Option<String>,
    #[serde(rename = "updatedAt", default)]
    updated_at: Option<String>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<String>,
    #[serde(default)]
    author: Option<Login>,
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
            state: issue_state(open, self.state_reason.as_deref()),
            assignees: self
                .assignees
                .unwrap_or_default()
                .into_iter()
                .filter_map(|assignee| {
                    let login = assignee.login?;
                    Some(IssueUser {
                        name: non_blank(assignee.name),
                        ..IssueUser::named(login)
                    })
                })
                .collect(),
            labels: self
                .labels
                .unwrap_or_default()
                .into_iter()
                .map(Label::into_label)
                .collect(),
            url: self.url.unwrap_or_default(),
            updated_at: self.updated_at,
            created_at: self.created_at,
            opened_by: self.author.and_then(Login::into_author),
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        }
    }
}

/// An issue's state from GitHub's `OPEN`/`CLOSED` and its state reason (`COMPLETED`, `NOT_PLANNED`,
/// `DUPLICATE`, or `REOPENED` and blank, which carry no close reason).
fn issue_state(open: bool, reason: Option<&str>) -> IssueState {
    if open {
        return IssueState::open();
    }
    let reason = match reason.map(str::trim) {
        Some(reason) if reason.eq_ignore_ascii_case("completed") => {
            Some(IssueStateReason::Completed)
        }
        Some(reason) if reason.eq_ignore_ascii_case("not_planned") => {
            Some(IssueStateReason::NotPlanned)
        }
        Some(reason) if reason.eq_ignore_ascii_case("duplicate") => {
            Some(IssueStateReason::Duplicate)
        }
        _ => None,
    };
    IssueState {
        reason,
        ..IssueState::closed()
    }
}

/// `text` unless it is missing or blank (GitHub answers `""` for an empty description or name).
fn non_blank(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.trim().is_empty())
}

fn label(name: String, color: Option<String>, description: Option<String>) -> IssueLabel {
    IssueLabel {
        name,
        color: non_blank(color),
        description: non_blank(description),
    }
}

// What `gh api graphql` answers. Every field a read does not need is left out, and every one
// that can be missing or null defaults, so a host that lacks a field still parses.

#[derive(Deserialize)]
struct GqlEnvelope {
    #[serde(default)]
    data: Option<GqlData>,
}

#[derive(Deserialize)]
struct GqlData {
    #[serde(default)]
    repository: Option<GqlRepo>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlRepo {
    #[serde(default)]
    viewer_permission: Option<String>,
    #[serde(default)]
    issue: Option<GqlIssue>,
    #[serde(default)]
    labels: Option<Connection<Label>>,
    #[serde(default)]
    assignable_users: Option<Connection<GqlUser>>,
    #[serde(default)]
    milestones: Option<Connection<GqlMilestone>>,
    #[serde(default)]
    issue_types: Option<Connection<GqlType>>,
    #[serde(default)]
    issues: Option<Connection<GqlIssue>>,
    #[serde(default)]
    open: Option<TotalCount>,
    #[serde(default)]
    closed: Option<TotalCount>,
    #[serde(default)]
    assigned: Option<TotalCount>,
    /// False when the repository has turned issues off; a fixture that leaves it out means on.
    #[serde(default)]
    has_issues_enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TotalCount {
    #[serde(default)]
    total_count: u64,
}

#[derive(Deserialize)]
struct ViewerEnvelope {
    #[serde(default)]
    data: Option<ViewerData>,
}

#[derive(Deserialize)]
struct ViewerData {
    #[serde(default)]
    viewer: Option<Login>,
}

/// One event of an issue's timeline, `__typename` telling which. Every field a type lacks is
/// absent, so all default.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlTimelineItem {
    #[serde(default, rename = "__typename")]
    kind: String,
    #[serde(default)]
    actor: Option<Login>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    label: Option<Label>,
    /// A union (user, bot, mannequin, organisation); each has a `login`.
    #[serde(default)]
    assignee: Option<Login>,
}

impl GqlTimelineItem {
    /// The activity entry, or `None` for an event type this adapter does not show.
    fn into_activity(self) -> Option<IssueActivity> {
        let label = self.label.map(|label| label.name);
        let assignee = self.assignee.and_then(|assignee| assignee.login);
        let change = match self.kind.as_str() {
            "ClosedEvent" => IssueChange::StateChanged {
                from: Some("open".to_owned()),
                to: "closed".to_owned(),
            },
            "ReopenedEvent" => IssueChange::StateChanged {
                from: Some("closed".to_owned()),
                to: "open".to_owned(),
            },
            "LabeledEvent" => IssueChange::LabelAdded { label: label? },
            "UnlabeledEvent" => IssueChange::LabelRemoved { label: label? },
            "AssignedEvent" => IssueChange::AssigneeAdded {
                assignee: assignee?,
            },
            "UnassignedEvent" => IssueChange::AssigneeRemoved {
                assignee: assignee?,
            },
            _ => return None,
        };
        Some(IssueActivity {
            actor: self.actor.and_then(|actor| actor.login),
            at: self.created_at,
            change,
        })
    }
}

#[derive(Deserialize)]
struct GqlParent {
    number: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
struct GqlLinkedPullRequest {
    number: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

impl GqlLinkedPullRequest {
    fn into_linked(self) -> LinkedPullRequest {
        let state = match self.state.as_deref() {
            Some("MERGED") => LinkedPullRequestState::Merged,
            Some("CLOSED") => LinkedPullRequestState::Closed,
            _ => LinkedPullRequestState::Open,
        };
        LinkedPullRequest {
            number: self.number.to_string(),
            title: self.title.unwrap_or_default(),
            url: self.url.unwrap_or_default(),
            state,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection<T> {
    /// GraphQL may put a `null` among the nodes.
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
    #[serde(default)]
    page_info: Option<PageInfo>,
}

impl<T> Default for Connection<T> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            page_info: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    has_next_page: bool,
    #[serde(default)]
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlUser {
    login: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
}

impl GqlUser {
    fn into_user(self) -> IssueUser {
        IssueUser {
            name: non_blank(self.name),
            avatar_url: non_blank(self.avatar_url),
            ..IssueUser::named(self.login)
        }
    }
}

#[derive(Deserialize)]
struct GqlMilestone {
    number: u64,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "dueOn", default)]
    due_on: Option<String>,
}

impl GqlMilestone {
    /// The id is the milestone's number, which is what `gh issue edit` and the REST API take.
    fn into_milestone(self) -> IssueMilestone {
        IssueMilestone {
            id: self.number.to_string(),
            title: self.title,
            description: non_blank(self.description),
            due_on: self.due_on,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlType {
    id: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    /// GitHub's colour name (`BLUE`), not a hex value.
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    is_enabled: Option<bool>,
}

impl GqlType {
    fn into_type(self) -> IssueType {
        IssueType {
            id: self.id,
            name: self.name,
            description: non_blank(self.description),
            color: self.color.as_deref().and_then(type_color),
        }
    }
}

/// The hex colour (no `#`) of one of GitHub's issue-type colour names, in Primer's emphasis
/// shades, since the API names the colour and the domain carries hex.
fn type_color(name: &str) -> Option<String> {
    let hex = match name.trim().to_ascii_uppercase().as_str() {
        "GRAY" => "59636e",
        "BLUE" => "0969da",
        "GREEN" => "1a7f37",
        "YELLOW" => "9a6700",
        "ORANGE" => "bc4c00",
        "RED" => "d1242f",
        "PINK" => "bf3989",
        "PURPLE" => "8250df",
        _ => return None,
    };
    Some(hex.to_owned())
}

/// Whether a failed `issueTypes` read means the field is unavailable rather than broken.
fn issue_types_unavailable(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("issuetype") || why.contains("issue type")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlComment {
    id: String,
    #[serde(default)]
    database_id: Option<u64>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    is_minimized: bool,
    #[serde(default)]
    minimized_reason: Option<String>,
    #[serde(default)]
    viewer_can_update: bool,
    #[serde(default)]
    viewer_can_delete: bool,
    #[serde(default)]
    viewer_can_minimize: bool,
    #[serde(default)]
    author: Option<Login>,
}

impl GqlComment {
    fn into_comment(self) -> IssueComment {
        let minimized = self
            .is_minimized
            .then(|| hide_reason(self.minimized_reason.as_deref()));
        IssueComment {
            id: comment_id(self.database_id, &self.id),
            url: non_blank(self.url),
            author: self.author.and_then(|author| author.login),
            body: self.body.unwrap_or_default(),
            created_at: self.created_at,
            minimized,
            permissions: IssuePermissions {
                can_update: self.viewer_can_update,
                can_delete: self.viewer_can_delete,
                can_minimize: self.viewer_can_minimize,
                ..IssuePermissions::default()
            },
        }
    }
}

/// A minimized comment's reason. GitHub reads it back lower-case and hyphenated (`off-topic`),
/// though the mutation takes `OFF_TOPIC`, so both spellings are accepted. GitHub's `LOW_QUALITY`
/// and a missing reason have no [`HideReason`] of their own; they read as spam, the closest.
fn hide_reason(reason: Option<&str>) -> HideReason {
    match reason
        .map(|reason| reason.trim().to_ascii_uppercase().replace(['-', ' '], "_"))
        .as_deref()
    {
        Some("ABUSE") => HideReason::Abuse,
        Some("OFF_TOPIC") => HideReason::OffTopic,
        Some("OUTDATED") => HideReason::Outdated,
        Some("DUPLICATE") => HideReason::Duplicate,
        Some("RESOLVED") => HideReason::Resolved,
        _ => HideReason::Spam,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlIssue {
    /// Absent from the follow-up timeline pages, which select only the timeline.
    #[serde(default)]
    number: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    state_reason: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    viewer_can_update: bool,
    #[serde(default)]
    viewer_can_delete: bool,
    #[serde(default)]
    viewer_can_label: bool,
    #[serde(default)]
    viewer_can_assign: bool,
    #[serde(default)]
    is_pinned: bool,
    #[serde(default)]
    author: Option<Login>,
    #[serde(default)]
    issue_type: Option<GqlType>,
    #[serde(default)]
    milestone: Option<GqlMilestone>,
    #[serde(default)]
    labels: Option<Connection<Label>>,
    #[serde(default)]
    assignees: Option<Connection<GqlUser>>,
    #[serde(default)]
    comments: Option<Connection<GqlComment>>,
    #[serde(default)]
    parent: Option<GqlParent>,
    #[serde(default)]
    closed_by_pull_requests_references: Option<Connection<GqlLinkedPullRequest>>,
    #[serde(default)]
    timeline_items: Option<Connection<GqlTimelineItem>>,
}

impl GqlIssue {
    /// The summary fields (labels, assignees and parent included), leaving the rest in place.
    fn take_summary(&mut self) -> IssueSummary {
        let summary = RawSummary {
            number: self.number,
            title: self.title.take(),
            state: self.state.take(),
            state_reason: self.state_reason.take(),
            assignees: None,
            labels: None,
            url: self.url.take(),
            updated_at: self.updated_at.take(),
            created_at: self.created_at.take(),
            author: self.author.take(),
        }
        .into_summary();
        IssueSummary {
            assignees: self
                .assignees
                .take()
                .unwrap_or_default()
                .nodes
                .into_iter()
                .flatten()
                .map(GqlUser::into_user)
                .collect(),
            labels: self
                .labels
                .take()
                .unwrap_or_default()
                .nodes
                .into_iter()
                .flatten()
                .map(Label::into_label)
                .collect(),
            parent: self.parent.take().map(|parent| IssueParent {
                key: parent.number.to_string(),
                title: parent.title.unwrap_or_default(),
                url: parent.url.unwrap_or_default(),
            }),
            ..summary
        }
    }

    /// The issue, with `comments` (every page) and the repository permission the viewer holds.
    ///
    /// Pinning needs `MAINTAIN` or `ADMIN`: GitHub's GraphQL has no viewer flag for it and its
    /// documentation does not name the role, so this is the conservative reading (a writer who may
    /// pin is then offered nothing, never a refusal). Labels and assignees follow the issue's own
    /// `viewerCanLabel` and `viewerCanAssign` (triage and above on an active repository).
    fn into_issue(
        mut self,
        viewer_permission: Option<&str>,
        comments: Vec<GqlComment>,
        timeline: Vec<GqlTimelineItem>,
    ) -> Issue {
        let can_pin = viewer_permission.is_some_and(|permission| {
            permission.eq_ignore_ascii_case("MAINTAIN") || permission.eq_ignore_ascii_case("ADMIN")
        });
        let author = self.author.as_ref().and_then(|author| author.login.clone());
        let summary = self.take_summary();
        // Oldest first: the opening, then the events GitHub lists in order.
        let mut activity = vec![IssueActivity {
            actor: author.clone(),
            at: summary.created_at.clone(),
            change: IssueChange::Opened,
        }];
        activity.extend(
            timeline
                .into_iter()
                .filter_map(GqlTimelineItem::into_activity),
        );
        Issue {
            body: self.body.unwrap_or_default(),
            author,
            linked_pull_requests: self
                .closed_by_pull_requests_references
                .unwrap_or_default()
                .nodes
                .into_iter()
                .flatten()
                .map(GqlLinkedPullRequest::into_linked)
                .collect(),
            activity,
            comments: comments.into_iter().map(GqlComment::into_comment).collect(),
            pinned: self.is_pinned,
            issue_type: self.issue_type.map(GqlType::into_type),
            milestone: self.milestone.map(GqlMilestone::into_milestone),
            permissions: IssuePermissions {
                can_update: self.viewer_can_update,
                can_delete: self.viewer_can_delete,
                can_minimize: false,
                can_pin,
                can_set_labels: self.viewer_can_label,
                can_set_assignees: self.viewer_can_assign,
            },
            capabilities: capabilities(),
            ..Issue::new(summary)
        }
    }
}

/// The repository object in a `gh api graphql` answer.
fn parse_repository(text: &str) -> Result<Option<GqlRepo>, IssueError> {
    let envelope: GqlEnvelope = parse_json("gh", text)?;
    Ok(envelope.data.and_then(|data| data.repository))
}

/// A `gh` failure that says the issue does not exist, as [`IssueError::NotFound`]. GraphQL words
/// it "Could not resolve to an Issue with the number of 1", which the CLI runner does not know.
fn not_found_as(err: IssueError, key: &str) -> IssueError {
    match err {
        IssueError::Failed(why) if why.to_lowercase().contains("could not resolve to an issue") => {
            IssueError::NotFound(key.to_owned())
        }
        other => other,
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

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LIST: &str = r#"[
        {"number": 7, "title": "Crash on launch", "state": "OPEN",
         "stateReason": "REOPENED",
         "assignees": [{"login": "alice", "name": "Alice A"}],
         "labels": [{"id": "LA_1", "name": "bug", "color": "d73a4a", "description": "Broken"}],
         "url": "https://github.com/o/r/issues/7", "updatedAt": "2026-01-02T03:04:05Z"},
        {"number": 3, "title": "Old", "state": "CLOSED", "stateReason": "NOT_PLANNED",
         "assignees": null, "labels": [{"name": "plain", "color": "", "description": ""}],
         "url": "https://github.com/o/r/issues/3"}
    ]"#;

    /// What `gh issue view --json` prints for a summary.
    const VIEW: &str = r#"{
        "number": 7, "title": "Crash on launch", "state": "OPEN", "stateReason": "",
        "assignees": [], "labels": [{"name": "bug"}],
        "url": "https://github.com/o/r/issues/7", "updatedAt": "2026-01-02T03:04:05Z"
    }"#;

    // Recorded `gh api graphql` answers (version 2.102.0); see the files.
    const ISSUE_CLOSED: &str = include_str!("github_fixtures/issue_closed.json");
    const ISSUE_PAGE1: &str = include_str!("github_fixtures/issue_rich_page1.json");
    const ISSUE_PAGE2: &str = include_str!("github_fixtures/issue_rich_page2.json");
    const ISSUE_LINKED_PR: &str = include_str!("github_fixtures/issue_linked_pr_page1.json");
    const TIMELINE_PAGE2: &str = include_str!("github_fixtures/timeline_page2.json");
    const ISSUE_SUB_ISSUE: &str = include_str!("github_fixtures/issue_sub_issue.json");
    const VIEWER: &str = include_str!("github_fixtures/viewer.json");
    const COUNTS: &str = include_str!("github_fixtures/counts.json");
    const LIST_PAGE1: &str = include_str!("github_fixtures/list_page1.json");
    const LIST_PAGE2: &str = include_str!("github_fixtures/list_page2.json");
    const ISSUE_MISSING: &str = include_str!("github_fixtures/issue_missing.json");
    const LABELS_PAGE1: &str = include_str!("github_fixtures/labels_page1.json");
    const LABELS_PAGE2: &str = include_str!("github_fixtures/labels_page2.json");
    const ASSIGNABLE_PAGE1: &str = include_str!("github_fixtures/assignable_page1.json");
    const ASSIGNABLE_PAGE2: &str = include_str!("github_fixtures/assignable_page2.json");
    const MILESTONES: &str = include_str!("github_fixtures/milestones.json");
    const TYPES: &str = include_str!("github_fixtures/types.json");
    const TYPES_USER_OWNED: &str = include_str!("github_fixtures/types_user_owned.json");

    #[test]
    fn list_output_is_parsed() -> TestResult {
        let issues = parse_list(LIST)?;
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].key, "7");
        assert_eq!(issues[0].state, IssueState::open());
        assert_eq!(
            issues[0].assignees,
            vec![IssueUser {
                name: Some("Alice A".to_owned()),
                ..IssueUser::named("alice")
            }]
        );
        assert_eq!(
            issues[0].labels,
            vec![IssueLabel {
                name: "bug".to_owned(),
                color: Some("d73a4a".to_owned()),
                description: Some("Broken".to_owned()),
            }]
        );
        assert_eq!(
            issues[0].updated_at.as_deref(),
            Some("2026-01-02T03:04:05Z")
        );
        assert_eq!(
            issues[1].state,
            IssueState {
                reason: Some(IssueStateReason::NotPlanned),
                ..IssueState::closed()
            }
        );
        // A blank colour or description is none.
        assert_eq!(issues[1].labels, vec![IssueLabel::named("plain")]);
        assert!(issues[1].assignees.is_empty());
        assert_eq!(issues[1].updated_at, None);
        assert_eq!(issues[1].tracker, IssueTrackerKind::GitHub);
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
                 'api graphql') cat <<'JSON'\n{ISSUE_CLOSED}\nJSON\n;;\n\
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
            if call[0] == "api" {
                // `gh api` takes no `--repo`: the repository is two string variables.
                assert!(call.iter().all(|arg| arg != "--repo"), "{call:?}");
                assert!(call.iter().any(|arg| arg == "owner=o"), "{call:?}");
                assert!(call.iter().any(|arg| arg == "name=r"), "{call:?}");
                continue;
            }
            let at = call.iter().position(|arg| arg == "--repo");
            let at = at.ok_or_else(|| format!("no --repo in {call:?}"))?;
            assert_eq!(call.get(at + 1).map(String::as_str), Some("o/r"));
            assert_eq!(at + 2, call.len(), "--repo comes last: {call:?}");
        }
        assert_eq!(calls[0][..3], ["api", "graphql", "-f"]);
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
            ..IssueFilter::default()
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
                "crash sort:updated-desc",
            ]]
        );
        Ok(())
    }

    #[tokio::test]
    async fn issues_turned_off_refuse_the_list_and_leave_the_counts_empty() -> TestResult {
        // One answer serves both the viewer query and the repository ones.
        let off = r#"{"data":{"viewer":{"login":"octocat"},"repository":{"hasIssuesEnabled":false,
            "open":{"totalCount":0},"closed":{"totalCount":0},"assigned":{"totalCount":0},
            "issues":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}"#;
        let bin = Bin::new()?;
        let program = stub_graphql(&bin, off, &[])?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let cancel = CancellationToken::new();
        assert!(matches!(
            gh.list(&IssueFilter::default(), &cancel).await,
            Err(IssueError::Invalid(why)) if why.contains("'o/r' repository has disabled issues")
        ));
        assert_eq!(gh.counts(&cancel).await?, IssueCounts::default());
        Ok(())
    }

    #[tokio::test]
    async fn plain_list_goes_through_graphql_not_search() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_graphql(&bin, LIST_PAGE1, &[("LP1", LIST_PAGE2)])?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let filter = IssueFilter {
            state: IssueStateFilter::All,
            ..IssueFilter::default()
        };
        let issues = gh.list(&filter, &CancellationToken::new()).await?;
        let keys: Vec<_> = issues.iter().map(|issue| issue.key.as_str()).collect();
        assert_eq!(keys, ["7", "3", "2"]);
        assert_eq!(issues[0].labels[0].color.as_deref(), Some("d73a4a"));
        assert_eq!(issues[0].assignees[0].login, "alice");
        assert_eq!(
            issues[1].state,
            IssueState {
                reason: Some(IssueStateReason::NotPlanned),
                ..IssueState::closed()
            }
        );
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2);
        let query = calls[0][3].clone();
        assert!(
            query.contains("orderBy: {field: UPDATED_AT, direction: DESC}"),
            "{query}"
        );
        assert!(!query.contains("states:"), "{query}");
        assert!(calls.iter().all(|call| call[0] == "api"));
        Ok(())
    }

    #[test]
    fn list_query_carries_state_labels_assignee_and_sort() {
        let filter = IssueFilter {
            labels: vec!["bug".to_owned(), " \"x\" ".to_owned()],
            sort: IssueSort::Created,
            limit: 20,
            ..IssueFilter::default()
        };
        let query = list_query(&filter, Some("alice"), 20);
        assert!(query.contains("issues(first: 20, after: $after, states: [OPEN], labels: [\"bug\",\"\\\"x\\\"\"], filterBy: {assignee: \"alice\"}, orderBy: {field: CREATED_AT, direction: DESC})"), "{query}");
        // Priority falls back to updated.
        let by_priority = IssueFilter {
            sort: IssueSort::Priority,
            ..IssueFilter::default()
        };
        assert!(list_query(&by_priority, None, 5).contains("field: UPDATED_AT"));
    }

    #[tokio::test]
    async fn at_me_lists_the_viewers_issues() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$*\" in\n*viewer*) cat <<'JSON'\n{VIEWER}\nJSON\n;;\n*) cat <<'JSON'\n{LIST_PAGE2}\nJSON\n;;\nesac"
        );
        let gh = tracker(&bin, bin.stub("gh", &script)?).with_repo("o/r");
        let filter = IssueFilter {
            assignee: Some("@me".to_owned()),
            ..IssueFilter::default()
        };
        gh.list(&filter, &CancellationToken::new()).await?;
        let calls = bin.calls("gh");
        assert!(calls[1][3].contains("filterBy: {assignee: \"octocat\"}"));
        Ok(())
    }

    #[test]
    fn a_search_is_ordered_by_a_sort_qualifier() {
        let sorted = |sort| {
            let filter = IssueFilter {
                sort,
                query: "crash".to_owned(),
                ..IssueFilter::default()
            };
            let args = list_args(&filter);
            args.iter()
                .position(|arg| arg == "--search")
                .map(|at| args[at + 1].clone())
        };
        assert_eq!(
            sorted(IssueSort::Updated).as_deref(),
            Some("crash sort:updated-desc")
        );
        // GitHub has no priority: it falls back to updated.
        assert_eq!(
            sorted(IssueSort::Priority).as_deref(),
            Some("crash sort:updated-desc")
        );
        assert_eq!(
            sorted(IssueSort::Created).as_deref(),
            Some("crash sort:created-desc")
        );
        // No free text: no search at all.
        assert!(!list_args(&IssueFilter::default()).contains(&"--search".to_owned()));
    }

    /// A stub `gh` that answers a `gh api graphql` call carrying `after=<cursor>` with that
    /// cursor's page in `follow`, and every other call with `first`.
    fn stub_graphql(
        bin: &Bin,
        first: &str,
        follow: &[(&str, &str)],
    ) -> std::io::Result<std::path::PathBuf> {
        let mut script = String::from("case \"$*\" in\n");
        for (cursor, page) in follow {
            script.push_str(&format!(
                "*after={cursor}*) cat <<'JSON'\n{page}\nJSON\n;;\n"
            ));
        }
        script.push_str(&format!("*) cat <<'JSON'\n{first}\nJSON\n;;\nesac"));
        bin.stub("gh", &script)
    }

    /// The `-f`/`-F` fields of a recorded `gh api graphql` call, `query` excluded.
    fn variables(call: &[String]) -> Vec<String> {
        let mut fields = Vec::new();
        let mut args = call.iter();
        while let Some(arg) = args.next() {
            if arg == "-f" || arg == "-F" {
                let field = args.next().map_or("", String::as_str);
                if !field.starts_with("query=") {
                    fields.push(format!("{arg} {field}"));
                }
            }
        }
        fields
    }

    #[tokio::test]
    async fn get_reads_the_issue_with_one_graphql_query() -> TestResult {
        let bin = Bin::new()?;
        let gh =
            tracker(&bin, stub_graphql(&bin, ISSUE_CLOSED, &[])?).with_repo("OpenThrottle/apex");
        let issue = gh.get("#71", &CancellationToken::new()).await?;
        assert_eq!(issue.summary.key, "71");
        assert_eq!(issue.body, "## Summary\n\nJust testing an issue...");
        assert_eq!(issue.author.as_deref(), Some("visormatt"));
        assert_eq!(
            issue.summary.state,
            IssueState {
                reason: Some(IssueStateReason::Completed),
                ..IssueState::closed()
            }
        );
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].id, "7403093578:IC_kwDOWBAGr88AAAABuUI-Sg");
        assert_eq!(
            issue.comments[0].permissions,
            IssuePermissions {
                can_update: true,
                can_delete: true,
                can_minimize: true,
                ..IssuePermissions::default()
            }
        );
        // ADMIN may pin; this recording predates viewerCanLabel, so labels and assignees are off.
        assert!(issue.permissions.can_pin && issue.permissions.can_update);
        assert_eq!(issue.capabilities, capabilities());
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0][..3], ["api", "graphql", "-f"]);
        assert_eq!(calls[0][3], format!("query={ISSUE_QUERY}"));
        assert_eq!(
            variables(&calls[0]),
            ["-f owner=OpenThrottle", "-f name=apex", "-F number=71"]
        );
        assert!(matches!(
            gh.get("ENG-1", &CancellationToken::new()).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn get_pages_comments_to_the_end_and_maps_every_field() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_graphql(&bin, ISSUE_PAGE1, &[("CURSOR1", ISSUE_PAGE2)])?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let issue = gh.get("7", &CancellationToken::new()).await?;

        assert_eq!(issue.summary.state, IssueState::open());
        assert_eq!(issue.summary.title, "Crash on launch");
        assert_eq!(
            issue.summary.created_at.as_deref(),
            Some("2026-01-01T00:00:00Z")
        );
        assert!(issue.pinned);
        assert_eq!(
            issue.summary.labels,
            vec![
                IssueLabel {
                    name: "bug".to_owned(),
                    color: Some("d73a4a".to_owned()),
                    description: Some("Something isn't working".to_owned()),
                },
                IssueLabel {
                    name: "ui".to_owned(),
                    color: Some("0e8a16".to_owned()),
                    description: None,
                },
            ]
        );
        assert_eq!(
            issue.summary.assignees,
            vec![
                IssueUser {
                    name: Some("Alice A".to_owned()),
                    avatar_url: Some("https://avatars.githubusercontent.com/u/1".to_owned()),
                    ..IssueUser::named("alice")
                },
                IssueUser::named("bot"),
            ]
        );
        assert_eq!(
            issue.issue_type,
            Some(IssueType {
                id: "IT_bug".to_owned(),
                name: "Bug".to_owned(),
                description: Some("An unexpected problem or behavior".to_owned()),
                color: Some("d1242f".to_owned()),
            })
        );
        assert_eq!(
            issue.milestone,
            Some(IssueMilestone {
                id: "3".to_owned(),
                title: "v1.0".to_owned(),
                description: None,
                due_on: Some("2026-03-01T00:00:00Z".to_owned()),
            })
        );
        // MAINTAIN may pin; the issue's own flags decide the rest.
        assert_eq!(
            issue.permissions,
            IssuePermissions {
                can_update: true,
                can_delete: false,
                can_minimize: false,
                can_pin: true,
                can_set_labels: true,
                can_set_assignees: true,
            }
        );

        // Both pages, in order; the null node is dropped.
        let ids: Vec<&str> = issue.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["101:IC_one", "102:IC_two", "IC_three"]);
        assert_eq!(issue.comments[0].author.as_deref(), Some("bob"));
        assert_eq!(
            issue.comments[0].url.as_deref(),
            Some("https://github.com/o/r/issues/7#issuecomment-101")
        );
        assert_eq!(issue.comments[0].minimized, None);
        assert!(issue.comments[0].permissions.can_minimize);
        assert!(!issue.comments[0].permissions.can_update);
        assert_eq!(issue.comments[1].minimized, Some(HideReason::Spam));
        assert_eq!(issue.comments[1].author, None);
        assert!(issue.comments[1].permissions.can_delete);
        assert_eq!(issue.comments[2].minimized, Some(HideReason::OffTopic));
        assert_eq!(issue.comments[2].body, "");
        assert_eq!(
            split_comment_id(&issue.comments[0].id),
            (Some(101), "IC_one")
        );
        assert_eq!(split_comment_id("IC_three"), (None, "IC_three"));

        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2);
        assert_eq!(
            variables(&calls[0]),
            ["-f owner=o", "-f name=r", "-F number=7"]
        );
        assert_eq!(
            variables(&calls[1]),
            ["-f owner=o", "-f name=r", "-F number=7", "-f after=CURSOR1"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_issue_is_not_found() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, ISSUE_MISSING, &[])?).with_repo("o/r");
        assert!(matches!(
            gh.get("9", &CancellationToken::new()).await,
            Err(IssueError::NotFound(key)) if key == "9"
        ));
        // gh exits 1 with GraphQL's own wording when the number is unknown.
        let failing = Bin::new()?;
        let program = failing.stub(
            "gh",
            "echo 'gh: Could not resolve to an Issue with the number of 9.' >&2; exit 1",
        )?;
        let gh = tracker(&failing, program).with_repo("o/r");
        assert!(matches!(
            gh.get("9", &CancellationToken::new()).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_pull_request_as_the_original_is_refused_plainly() -> TestResult {
        let bin = Bin::new()?;
        let program = bin.stub(
            "gh",
            &format!(
                "case \"$*\" in\n\
                 'issue close'*) echo '`--duplicate-of` must reference an issue' >&2; \
                 echo 'USAGE' >&2; exit 1;;\n\
                 *) cat <<'JSON'\n{VIEW}\nJSON\n;;\nesac"
            ),
        )?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let result = gh
            .transition_with(
                "7",
                "close",
                Some(IssueStateReason::Duplicate),
                Some("1"),
                &CancellationToken::new(),
            )
            .await;
        assert!(matches!(
            result,
            Err(IssueError::Invalid(why)) if why == "#1 is a pull request, not an issue, so it cannot be the original"
        ));
        Ok(())
    }

    #[tokio::test]
    async fn without_a_repository_name_graphql_uses_gh_placeholders() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, ISSUE_CLOSED, &[])?);
        gh.get("71", &CancellationToken::new()).await?;
        assert_eq!(
            variables(&bin.calls("gh")[0]),
            ["-F owner={owner}", "-F name={repo}", "-F number=71"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_enterprise_host_is_passed_to_graphql_too() -> TestResult {
        let bin = Bin::new()?;
        let seen = bin.path().join("host");
        let program = bin.stub(
            "gh",
            &format!(
                "echo \"$GH_HOST\" > '{}'\ncat <<'JSON'\n{ISSUE_CLOSED}\nJSON\n",
                seen.display()
            ),
        )?;
        let mut gh = tracker(&bin, program).with_repo("o/r");
        gh.host = Some("git.example.com".to_owned());
        gh.get("71", &CancellationToken::new()).await?;
        assert_eq!(std::fs::read_to_string(seen)?.trim(), "git.example.com");
        Ok(())
    }

    #[tokio::test]
    async fn a_closed_by_pull_request_issue_has_its_timeline_and_links() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_graphql(&bin, ISSUE_LINKED_PR, &[("TL1", TIMELINE_PAGE2)])?;
        let gh = tracker(&bin, program).with_repo("cli/cli");
        let issue = gh.get("15231", &CancellationToken::new()).await?;
        assert_eq!(
            issue.linked_pull_requests,
            vec![LinkedPullRequest {
                number: "15238".to_owned(),
                title: "Add `--attach` to `gh pr review`".to_owned(),
                url: "https://github.com/cli/cli/pull/15238".to_owned(),
                state: LinkedPullRequestState::Merged,
            }]
        );
        assert!(issue.summary.parent.is_none());
        let at = |actor: &str, at: &str, change: IssueChange| IssueActivity {
            actor: Some(actor.to_owned()),
            at: Some(at.to_owned()),
            change,
        };
        let state = |from: &str, to: &str| IssueChange::StateChanged {
            from: Some(from.to_owned()),
            to: to.to_owned(),
        };
        assert_eq!(
            issue.activity,
            vec![
                at("connorads", "2026-12-04T13:33:19Z", IssueChange::Opened),
                at(
                    "github-actions",
                    "2026-12-04T13:33:28Z",
                    IssueChange::LabelAdded {
                        label: "needs-triage".to_owned()
                    }
                ),
                at(
                    "cli-triage",
                    "2026-12-04T13:40:59Z",
                    IssueChange::LabelAdded {
                        label: "enhancement".to_owned()
                    }
                ),
                at(
                    "cli-triage",
                    "2026-12-04T13:40:59Z",
                    IssueChange::LabelAdded {
                        label: "gh-pr".to_owned()
                    }
                ),
                at(
                    "github-actions",
                    "2026-12-04T13:41:09Z",
                    IssueChange::LabelRemoved {
                        label: "needs-triage".to_owned()
                    }
                ),
                at("BagToad", "2026-12-04T16:53:45Z", state("open", "closed")),
                // The second page: a reopen, an assignment, an unassignment, a close with no actor.
                at("BagToad", "2026-12-05T09:00:00Z", state("closed", "open")),
                at(
                    "BagToad",
                    "2026-12-05T09:01:00Z",
                    IssueChange::AssigneeAdded {
                        assignee: "williammartin".to_owned()
                    }
                ),
                at(
                    "BagToad",
                    "2026-12-05T09:02:00Z",
                    IssueChange::AssigneeRemoved {
                        assignee: "copilot-swe-agent".to_owned()
                    }
                ),
                IssueActivity {
                    actor: None,
                    at: Some("2026-12-05T10:00:00Z".to_owned()),
                    change: state("open", "closed"),
                },
            ]
        );
        // One query for the issue, one for the timeline's second page, which carries the cursor.
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1][3], format!("query={TIMELINE_QUERY}"));
        assert!(variables(&calls[1]).contains(&"-f after=TL1".to_owned()));
        Ok(())
    }

    #[tokio::test]
    async fn a_sub_issue_has_its_parent_and_every_linked_pull_request() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, ISSUE_SUB_ISSUE, &[])?).with_repo("o/r");
        let issue = gh.get("12", &CancellationToken::new()).await?;
        assert_eq!(
            issue.summary.parent,
            Some(IssueParent {
                key: "3".to_owned(),
                title: "Epic: sub-issues".to_owned(),
                url: "https://github.com/o/r/issues/3".to_owned(),
            })
        );
        let states: Vec<_> = issue
            .linked_pull_requests
            .iter()
            .map(|pr| (pr.number.as_str(), pr.state))
            .collect();
        assert_eq!(
            states,
            [
                ("20", LinkedPullRequestState::Open),
                ("19", LinkedPullRequestState::Closed)
            ]
        );
        assert_eq!(
            issue.activity.iter().map(|a| &a.change).collect::<Vec<_>>(),
            [
                &IssueChange::Opened,
                &IssueChange::AssigneeAdded {
                    assignee: "alice".to_owned()
                }
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn counts_are_exact_from_one_query_after_the_viewer_login() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$*\" in\n*viewer*) cat <<'JSON'\n{VIEWER}\nJSON\n;;\n*) cat <<'JSON'\n{COUNTS}\nJSON\n;;\nesac"
        );
        let gh = tracker(&bin, bin.stub("gh", &script)?).with_repo("o/r");
        let counts = gh.counts(&CancellationToken::new()).await?;
        assert_eq!(
            counts,
            IssueCounts {
                open: Some(IssueCount::exact(1094)),
                assigned: Some(IssueCount::exact(7)),
                closed: Some(IssueCount::exact(5720)),
                all: Some(IssueCount::exact(6814)),
            }
        );
        // Two calls: the login (the filter needs it as a value), then the one counts query.
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][3], format!("query={VIEWER_QUERY}"));
        assert_eq!(calls[1][3], format!("query={COUNTS_QUERY}"));
        assert!(variables(&calls[1]).contains(&"-f login=octocat".to_owned()));
        assert!(!COUNTS_QUERY.contains("search"));
        Ok(())
    }

    #[tokio::test]
    async fn gh_failures_in_counts_and_get_keep_their_errors() -> TestResult {
        let cancel = CancellationToken::new();
        let bin = Bin::new()?;
        let program = bin.stub(
            "gh",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 1",
        )?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let Err(IssueError::Failed(why)) = gh.counts(&cancel).await else {
            return Err("expected a failure".into());
        };
        assert!(why.contains("gh auth login"), "{why}");
        let bin = Bin::new()?;
        let program = bin.stub(
            "gh",
            "echo 'gh: API rate limit exceeded for user ID 1. (HTTP 403)' >&2; exit 1",
        )?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let Err(IssueError::Failed(why)) = gh.get("1", &cancel).await else {
            return Err("expected a failure".into());
        };
        assert!(why.contains("rate limit"), "{why}");
        // No `gh` at all is still the install hint.
        let mut gh = GhTracker::new(PathBuf::from("/tmp"), None).with_repo("o/r");
        gh.gh = "gh-that-does-not-exist".into();
        assert!(matches!(
            gh.counts(&cancel).await,
            Err(IssueError::Unavailable(_))
        ));
        Ok(())
    }

    #[test]
    fn capabilities_are_on_but_for_what_github_lacks() {
        let gh = GhTracker::new(PathBuf::from("/tmp"), None);
        let on = gh.capabilities();
        assert!(on.multiple_assignees && on.parent && on.activity && on.counts);
        assert!(!on.priority && !on.set_priority && !on.project && !on.cycle && !on.estimate);
    }

    #[tokio::test]
    async fn labels_are_paged_with_colours_and_descriptions() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_graphql(&bin, LABELS_PAGE1, &[("Mg", LABELS_PAGE2)])?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let labels = gh.labels(&CancellationToken::new()).await?;
        let names: Vec<&str> = labels.iter().map(|label| label.name.as_str()).collect();
        assert_eq!(names, ["accessibility", "bug", "ui"]);
        assert_eq!(labels[0].name, "accessibility");
        assert_eq!(labels[0].color.as_deref(), Some("9ce9f4"));
        assert_eq!(labels[0].description, None);
        assert_eq!(
            labels[1].description.as_deref(),
            Some("Something isn't working")
        );
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][3], format!("query={LABELS_QUERY}"));
        assert_eq!(variables(&calls[0]), ["-f owner=o", "-f name=r"]);
        assert_eq!(
            variables(&calls[1]),
            ["-f owner=o", "-f name=r", "-f after=Mg"]
        );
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
    async fn a_posted_comment_is_read_back_with_its_id() -> TestResult {
        let bin = Bin::new()?;
        let stub = bin.stub(
            "gh",
            &format!(
                "case \"$*\" in\n\
                 'issue comment'*) echo 'https://github.com/o/r/issues/7#issuecomment-101';;\n\
                 *after=CURSOR1*) cat <<'JSON'\n{ISSUE_PAGE2}\nJSON\n;;\n\
                 'api graphql'*) cat <<'JSON'\n{ISSUE_PAGE1}\nJSON\n;;\n\
                 *) echo ok;;\nesac"
            ),
        )?;
        let gh = tracker(&bin, stub).with_repo("o/r");
        let comment = gh
            .comment("7", "Looks like a race.", &CancellationToken::new())
            .await?;
        assert_eq!(comment.id, "101:IC_one");
        assert_eq!(
            comment_id_from_url("https://github.com/o/r/issues/7#issuecomment-55\n"),
            Some(55)
        );
        assert_eq!(comment_id_from_url("ok"), None);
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

    /// A stub `gh` whose `issue create` fails with `stderr` when it is given a `--label`, and
    /// files issue 7 otherwise; `issue view` answers as in [`stub_gh`].
    fn stub_label_refusing_gh(bin: &Bin, stderr: &str) -> std::io::Result<std::path::PathBuf> {
        bin.stub(
            "gh",
            &format!(
                "case \"$1 $2\" in\n\
                 'issue view') cat <<'JSON'\n{VIEW}\nJSON\n;;\n\
                 'issue create') case \"$*\" in *--label*) echo '{stderr}' >&2; exit 1;; esac; \
                 echo https://github.com/OpenThrottle/apex/issues/7;;\n\
                 *) echo ok;;\nesac"
            ),
        )
    }

    fn feedback_issue() -> NewIssue {
        NewIssue {
            title: "Crash".to_owned(),
            body: "It crashes.".to_owned(),
            labels: vec!["bug".to_owned()],
            assignees: Vec::new(),
        }
    }

    #[tokio::test]
    async fn feedback_is_filed_to_the_named_repository_with_its_label() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?).with_repo("OpenThrottle/apex");
        let summary =
            crate::file_feedback(&gh, &feedback_issue(), &CancellationToken::new()).await?;
        assert_eq!(summary.key, "7");
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].windows(2).any(|w| w == ["--label", "bug"]));
        assert!(
            calls[0]
                .windows(2)
                .any(|w| w == ["--repo", "OpenThrottle/apex"])
        );
        Ok(())
    }

    #[tokio::test]
    async fn feedback_retries_once_without_labels_when_a_label_is_refused() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_label_refusing_gh(&bin, "could not add label: 'bug' not found")?;
        let gh = tracker(&bin, program);
        let summary =
            crate::file_feedback(&gh, &feedback_issue(), &CancellationToken::new()).await?;
        assert_eq!(summary.key, "7");
        let creates: Vec<_> = bin
            .calls("gh")
            .into_iter()
            .filter(|call| call[..2] == ["issue", "create"])
            .collect();
        assert_eq!(creates.len(), 2);
        assert!(creates[0].iter().any(|arg| arg == "--label"));
        assert!(!creates[1].iter().any(|arg| arg == "--label"));
        Ok(())
    }

    #[tokio::test]
    async fn feedback_failing_for_another_reason_is_not_retried() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_label_refusing_gh(&bin, "HTTP 500 server error")?;
        let gh = tracker(&bin, program);
        // The stub only fails when given a label, so no label would succeed: an unrelated
        // failure must surface from the first call instead of being retried.
        let result = crate::file_feedback(&gh, &feedback_issue(), &CancellationToken::new()).await;
        assert!(matches!(result, Err(IssueError::Failed(_))), "{result:?}");
        assert_eq!(bin.calls("gh").len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn feedback_with_an_empty_title_is_invalid_and_signed_out_gh_is_unavailable() -> TestResult
    {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_gh(&bin, VIEW)?);
        let blank = NewIssue {
            title: "  ".to_owned(),
            ..feedback_issue()
        };
        assert!(matches!(
            crate::file_feedback(&gh, &blank, &CancellationToken::new()).await,
            Err(IssueError::Invalid(_))
        ));
        let signed_out = bin.stub(
            "gh",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4",
        )?;
        let gh = tracker(&bin, signed_out);
        match crate::file_feedback(&gh, &feedback_issue(), &CancellationToken::new()).await {
            Err(IssueError::Unavailable(message)) => {
                assert_eq!(message, "Not signed in: run `gh auth login`");
            }
            other => panic!("{other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn assignable_users_are_paged_and_identified_by_login() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_graphql(&bin, ASSIGNABLE_PAGE1, &[("Y3Vyc29y", ASSIGNABLE_PAGE2)])?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let users = gh.assignable_users(&CancellationToken::new()).await?;
        assert_eq!(
            users,
            vec![
                IssueUser {
                    name: Some("Austin Beattie".to_owned()),
                    avatar_url: Some(
                        "https://avatars.githubusercontent.com/u/6845951?v=4".to_owned()
                    ),
                    ..IssueUser::named("ajbeattie")
                },
                IssueUser {
                    avatar_url: Some("https://avatars.githubusercontent.com/u/2?v=4".to_owned()),
                    ..IssueUser::named("octobot")
                },
            ]
        );
        let calls = bin.calls("gh");
        assert_eq!(calls[0][3], format!("query={ASSIGNABLE_QUERY}"));
        assert_eq!(
            variables(&calls[1]),
            ["-f owner=o", "-f name=r", "-f after=Y3Vyc29y"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn milestones_are_the_open_ones_by_number() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, MILESTONES, &[])?).with_repo("o/r");
        let milestones = gh.milestones(&CancellationToken::new()).await?;
        assert_eq!(
            milestones,
            vec![
                IssueMilestone {
                    id: "3".to_owned(),
                    title: "v1.0".to_owned(),
                    description: Some("First release".to_owned()),
                    due_on: Some("2026-03-01T00:00:00Z".to_owned()),
                },
                IssueMilestone {
                    id: "4".to_owned(),
                    title: "Later".to_owned(),
                    description: None,
                    due_on: None,
                },
            ]
        );
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0][3], format!("query={MILESTONES_QUERY}"));
        assert!(MILESTONES_QUERY.contains("states: OPEN"));
        Ok(())
    }

    #[tokio::test]
    async fn issue_types_skip_disabled_ones_and_map_colours() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, TYPES, &[])?).with_repo("o/r");
        let types = gh.types(&CancellationToken::new()).await?;
        assert_eq!(
            types,
            vec![
                IssueType {
                    id: "IT_kwDOD3royc4B2mWq".to_owned(),
                    name: "Task".to_owned(),
                    description: Some("A specific piece of work".to_owned()),
                    color: Some("9a6700".to_owned()),
                },
                IssueType {
                    id: "IT_kwDOD3royc4B2mWr".to_owned(),
                    name: "Bug".to_owned(),
                    description: Some("An unexpected problem or behavior".to_owned()),
                    color: Some("d1242f".to_owned()),
                },
            ]
        );
        assert_eq!(bin.calls("gh")[0][3], format!("query={TYPES_QUERY}"));
        Ok(())
    }

    #[tokio::test]
    async fn a_user_owned_repository_has_no_issue_types() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, TYPES_USER_OWNED, &[])?).with_repo("me/r");
        assert!(gh.types(&CancellationToken::new()).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn unavailable_issue_types_are_empty_not_an_error() -> TestResult {
        let bin = Bin::new()?;
        let program = bin.stub(
            "gh",
            "echo 'gh: Field '\\''issueTypes'\\'' doesn'\\''t exist on type Repository' >&2; exit 1",
        )?;
        let gh = tracker(&bin, program).with_repo("o/r");
        assert!(gh.types(&CancellationToken::new()).await?.is_empty());
        // Any other failure still is one.
        let other = Bin::new()?;
        let program = other.stub("gh", "echo 'gh: HTTP 502' >&2; exit 1")?;
        let gh = tracker(&other, program).with_repo("o/r");
        assert!(matches!(
            gh.types(&CancellationToken::new()).await,
            Err(IssueError::Failed(_))
        ));
        Ok(())
    }

    #[test]
    fn pinning_needs_maintain_and_labels_follow_the_issue_flags() -> TestResult {
        let page = parse_repository(ISSUE_PAGE1)?.and_then(|repo| repo.issue);
        let page = page.ok_or("no issue")?;
        let writer = page.into_issue(Some("WRITE"), Vec::new(), Vec::new());
        assert!(!writer.permissions.can_pin);
        assert!(writer.permissions.can_set_labels && writer.permissions.can_set_assignees);
        let admin = parse_repository(ISSUE_PAGE1)?
            .and_then(|repo| repo.issue)
            .ok_or("no issue")?
            .into_issue(Some("ADMIN"), Vec::new(), Vec::new());
        assert!(admin.permissions.can_pin);
        Ok(())
    }

    #[test]
    fn state_reasons_and_hide_reasons_map() {
        assert_eq!(issue_state(true, Some("REOPENED")), IssueState::open());
        assert_eq!(issue_state(false, Some("")), IssueState::closed());
        assert_eq!(
            issue_state(false, Some("DUPLICATE")).reason,
            Some(IssueStateReason::Duplicate)
        );
        for (name, reason) in [
            ("ABUSE", HideReason::Abuse),
            ("OUTDATED", HideReason::Outdated),
            ("DUPLICATE", HideReason::Duplicate),
            ("RESOLVED", HideReason::Resolved),
            ("LOW_QUALITY", HideReason::Spam),
            // How GitHub reads them back.
            ("off-topic", HideReason::OffTopic),
            ("outdated", HideReason::Outdated),
            ("low-quality", HideReason::Spam),
        ] {
            assert_eq!(hide_reason(Some(name)), reason);
        }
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

    // Writes. A stub `gh` that answers the rich issue's reads (two comment pages), the issue
    // node id lookup, `issue view` with an open issue, and every write with `{}`; each write's
    // argv and stdin are asserted from the recording.

    fn writes_stub(bin: &Bin) -> std::io::Result<std::path::PathBuf> {
        bin.stub(
            "gh",
            &format!(
                "case \"$*\" in\n\
                 'api graphql --input -') echo '{{\"data\":{{}}}}';;\n\
                 'api --method'*) echo '{{}}';;\n\
                 *'issue(number: $number) {{ id }} }} }}'*) echo '{{\"data\":{{\"repository\":{{\"issue\":{{\"id\":\"I_node\"}}}}}}}}';;\n\
                 *after=CURSOR1*) cat <<'JSON'\n{ISSUE_PAGE2}\nJSON\n;;\n\
                 'api graphql'*) cat <<'JSON'\n{ISSUE_PAGE1}\nJSON\n;;\n\
                 'issue view'*) cat <<'JSON'\n{VIEW}\nJSON\n;;\n\
                 *) echo ok;;\nesac"
            ),
        )
    }

    fn written(bin: &Bin) -> Result<Value, serde_json::Error> {
        serde_json::from_str(&bin.stdin("gh"))
    }

    /// The calls that are not the issue read (`gh api graphql -f query=…`).
    fn writes_of(bin: &Bin) -> Vec<Vec<String>> {
        bin.calls("gh")
            .into_iter()
            .filter(|call| !(call[0] == "api" && call[2] == "-f"))
            .collect()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|&item| item.to_owned()).collect()
    }

    #[tokio::test]
    async fn editing_an_issue_sends_title_and_body_as_json_on_stdin() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        let issue = gh
            .update(
                "#7",
                Some(" New \"title\" "),
                Some("Body\nwith `ticks`"),
                &cancel,
            )
            .await?;
        assert_eq!(issue.summary.key, "7");
        assert_eq!(
            writes_of(&bin),
            vec![strings(&[
                "api",
                "--method",
                "PATCH",
                "repos/o/r/issues/7",
                "--input",
                "-"
            ])]
        );
        assert_eq!(
            written(&bin)?,
            json!({"title": "New \"title\"", "body": "Body\nwith `ticks`"})
        );
        // Only the title.
        gh.update("7", Some("T"), None, &cancel).await?;
        assert!(bin.stdin("gh").ends_with(r#"{"title":"T"}"#));
        let before = bin.calls("gh").len();
        assert!(matches!(
            gh.update("7", None, None, &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(matches!(
            gh.update("7", Some("  "), None, &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert_eq!(bin.calls("gh").len(), before);
        Ok(())
    }

    #[tokio::test]
    async fn editing_without_a_repository_name_uses_gh_placeholders() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?);
        gh.update("7", Some("T"), None, &CancellationToken::new())
            .await?;
        assert_eq!(
            bin.calls("gh")[0],
            strings(&[
                "api",
                "--method",
                "PATCH",
                "repos/{owner}/{repo}/issues/7",
                "--input",
                "-"
            ])
        );
        Ok(())
    }

    #[tokio::test]
    async fn editing_a_comment_patches_by_database_id_and_reads_it_back() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        let comment = gh
            .update_comment("7", "101:IC_one", " Fixed. ", &cancel)
            .await?;
        assert_eq!(comment.id, "101:IC_one");
        assert_eq!(
            writes_of(&bin),
            vec![strings(&[
                "api",
                "--method",
                "PATCH",
                "repos/o/r/issues/comments/101",
                "--input",
                "-"
            ])]
        );
        assert_eq!(written(&bin)?, json!({"body": "Fixed."}));
        let before = bin.calls("gh").len();
        assert!(matches!(
            gh.update_comment("7", "IC_one", "x", &cancel).await,
            Err(IssueError::Invalid(why)) if why.contains("numeric")
        ));
        assert!(matches!(
            gh.update_comment("7", "101:IC_one", " ", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert_eq!(bin.calls("gh").len(), before);
        // A comment the issue does not have.
        assert!(matches!(
            gh.update_comment("7", "999:IC_nope", "x", &cancel).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn deleting_a_comment_is_a_rest_delete_with_no_body() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.delete_comment("7", "102:IC_two", &CancellationToken::new())
            .await?;
        assert_eq!(
            bin.calls("gh"),
            vec![strings(&[
                "api",
                "--method",
                "DELETE",
                "repos/o/r/issues/comments/102"
            ])]
        );
        assert_eq!(bin.stdin("gh"), "");
        Ok(())
    }

    #[tokio::test]
    async fn hiding_and_unhiding_use_the_node_id() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        let hidden = gh
            .hide_comment("7", "102:IC_two", HideReason::OffTopic, &cancel)
            .await?;
        assert_eq!(hidden.id, "102:IC_two");
        assert_eq!(
            writes_of(&bin),
            vec![strings(&["api", "graphql", "--input", "-"])]
        );
        assert_eq!(
            written(&bin)?,
            json!({"query": MINIMIZE_COMMENT,
                   "variables": {"id": "IC_two", "classifier": "OFF_TOPIC"}})
        );
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.unhide_comment("7", "102:IC_two", &cancel).await?;
        assert_eq!(
            written(&bin)?,
            json!({"query": UNMINIMIZE_COMMENT, "variables": {"id": "IC_two"}})
        );
        for (reason, name) in [
            (HideReason::Spam, "SPAM"),
            (HideReason::Abuse, "ABUSE"),
            (HideReason::Outdated, "OUTDATED"),
            (HideReason::Duplicate, "DUPLICATE"),
            (HideReason::Resolved, "RESOLVED"),
        ] {
            assert_eq!(classifier(reason), name);
        }
        Ok(())
    }

    #[tokio::test]
    async fn pin_unpin_and_delete_look_up_the_node_id_first() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        gh.pin("7", &cancel).await?;
        let calls = bin.calls("gh");
        assert_eq!(calls[0][..3], ["api", "graphql", "-f"]);
        assert_eq!(calls[0][3], format!("query={ISSUE_ID_QUERY}"));
        assert_eq!(
            variables(&calls[0]),
            ["-f owner=o", "-f name=r", "-F number=7"]
        );
        assert_eq!(calls[1], strings(&["api", "graphql", "--input", "-"]));
        assert_eq!(
            written(&bin)?,
            json!({"query": PIN_ISSUE, "variables": {"id": "I_node"}})
        );
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.unpin("7", &cancel).await?;
        assert_eq!(
            written(&bin)?,
            json!({"query": UNPIN_ISSUE, "variables": {"id": "I_node"}})
        );
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.delete("7", &cancel).await?;
        assert_eq!(
            written(&bin)?,
            json!({"query": DELETE_ISSUE, "variables": {"id": "I_node"}})
        );
        // Deleting reads nothing back: the id lookup and the mutation only.
        assert_eq!(bin.calls("gh").len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn assignees_are_diffed_into_one_edit() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        // The issue has alice and bot.
        gh.set_assignees("7", &strings(&["Bot", " carol ", "carol"]), &cancel)
            .await?;
        assert_eq!(
            writes_of(&bin),
            vec![strings(&[
                "issue",
                "edit",
                "7",
                "--add-assignee",
                "carol",
                "--remove-assignee",
                "alice",
                "--repo",
                "o/r"
            ])]
        );
        // Nothing changed: no edit at all, the current issue comes back.
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let issue = gh
            .set_assignees("7", &strings(&["bot", "alice"]), &cancel)
            .await?;
        assert!(writes_of(&bin).is_empty());
        assert_eq!(issue.summary.assignees.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn labels_are_diffed_into_one_edit() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        // The issue has bug and ui.
        gh.set_labels("7", &strings(&["BUG", "needs triage"]), &cancel)
            .await?;
        assert_eq!(
            writes_of(&bin),
            vec![strings(&[
                "issue",
                "edit",
                "7",
                "--add-label",
                "needs triage",
                "--remove-label",
                "ui",
                "--repo",
                "o/r"
            ])]
        );
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.set_labels("7", &strings(&["ui", "bug"]), &cancel)
            .await?;
        assert!(writes_of(&bin).is_empty());
        // Clearing every label removes both.
        gh.set_labels("7", &[], &cancel).await?;
        assert_eq!(
            writes_of(&bin),
            vec![strings(&[
                "issue",
                "edit",
                "7",
                "--remove-label",
                "bug",
                "--remove-label",
                "ui",
                "--repo",
                "o/r"
            ])]
        );
        Ok(())
    }

    #[tokio::test]
    async fn type_is_set_and_cleared_through_update_issue() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        gh.set_type("7", Some("IT_bug"), &cancel).await?;
        assert_eq!(
            written(&bin)?,
            json!({"query": SET_ISSUE_TYPE, "variables": {"id": "I_node", "typeId": "IT_bug"}})
        );
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.set_type("7", None, &cancel).await?;
        assert_eq!(
            written(&bin)?,
            json!({"query": SET_ISSUE_TYPE, "variables": {"id": "I_node", "typeId": null}})
        );
        Ok(())
    }

    #[tokio::test]
    async fn milestone_is_set_by_number_and_cleared_with_null() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        gh.set_milestone("7", Some("3"), &cancel).await?;
        assert_eq!(
            writes_of(&bin),
            vec![strings(&[
                "api",
                "--method",
                "PATCH",
                "repos/o/r/issues/7",
                "--input",
                "-"
            ])]
        );
        assert_eq!(written(&bin)?, json!({"milestone": 3}));
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.set_milestone("7", None, &cancel).await?;
        assert_eq!(written(&bin)?, json!({"milestone": null}));
        assert!(matches!(
            gh.set_milestone("7", Some("v1.0"), &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn closing_with_a_reason_passes_it_to_gh_issue_close() -> TestResult {
        let cancel = CancellationToken::new();
        for (reason, flags) in [
            (IssueStateReason::Completed, vec!["--reason", "completed"]),
            (
                IssueStateReason::NotPlanned,
                vec!["--reason", "not planned"],
            ),
            (IssueStateReason::Duplicate, vec!["--reason", "duplicate"]),
        ] {
            let bin = Bin::new()?;
            let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
            gh.transition_with("#7", "close", Some(reason), None, &cancel)
                .await?;
            let mut want = vec!["issue", "close", "7"];
            want.extend(flags);
            want.extend(["--repo", "o/r"]);
            assert_eq!(writes_of(&bin)[1], strings(&want));
        }
        // A duplicate names its original by number or `#number`.
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        gh.transition_with(
            "7",
            "close",
            Some(IssueStateReason::Duplicate),
            Some("#9"),
            &cancel,
        )
        .await?;
        assert_eq!(
            writes_of(&bin)[1],
            strings(&[
                "issue",
                "close",
                "7",
                "--duplicate-of",
                "9",
                "--repo",
                "o/r"
            ])
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_close_that_makes_no_sense_is_refused_before_gh_closes_anything() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, writes_stub(&bin)?).with_repo("o/r");
        let cancel = CancellationToken::new();
        for (transition, reason, original) in [
            ("close", Some(IssueStateReason::Completed), Some("9")),
            ("close", Some(IssueStateReason::Duplicate), Some("7")),
            ("close", Some(IssueStateReason::Duplicate), Some("ENG-1")),
            ("reopen", Some(IssueStateReason::Completed), None),
        ] {
            assert!(
                matches!(
                    gh.transition_with("7", transition, reason, original, &cancel)
                        .await,
                    Err(IssueError::Invalid(_))
                ),
                "{transition} {reason:?} {original:?}"
            );
        }
        assert!(bin.calls("gh").is_empty());
        // No reason and no original is the plain close.
        gh.transition_with("7", "close", None, None, &cancel)
            .await?;
        assert_eq!(
            writes_of(&bin)[1],
            strings(&["issue", "close", "7", "--repo", "o/r"])
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_write_says_what_permission_is_missing() -> TestResult {
        let bin = Bin::new()?;
        let program = bin.stub(
            "gh",
            "echo 'gh: Must have admin rights to Repository. (HTTP 403)' >&2; exit 1",
        )?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let cancel = CancellationToken::new();
        let Err(IssueError::Failed(why)) = gh.update_comment("7", "101:IC_one", "x", &cancel).await
        else {
            return Err("expected a permission failure".into());
        };
        assert!(
            why.contains("do not have permission to edit this comment"),
            "{why}"
        );
        assert!(why.contains("Must have admin rights"), "{why}");
        Ok(())
    }

    #[test]
    fn write_errors_are_told_apart() {
        let missing = IssueError::NotFound("gh: Not Found (HTTP 404)".to_owned());
        assert!(matches!(
            write_error(missing, "7", "edit this issue"),
            IssueError::NotFound(subject) if subject == "7"
        ));
        let label = IssueError::NotFound("gh: could not add label: 'nope' not found".to_owned());
        assert!(matches!(
            write_error(label, "7", "change labels"),
            IssueError::Invalid(why) if why == "could not add label: 'nope' not found"
        ));
        let graphql = IssueError::Failed(
            "gh api failed: gh: Could not resolve to a node with the global id of 'x'".to_owned(),
        );
        assert!(matches!(
            write_error(graphql, "7 (comment x)", "hide this comment"),
            IssueError::NotFound(subject) if subject == "7 (comment x)"
        ));
        for denied in [
            "gh api failed: gh: Resource not accessible by integration (HTTP 403)",
            "gh api failed: gh: MINIMIZE_COMMENT: Viewer does not have permission to minimize",
            "gh api failed: gh: Must have push access to repository",
        ] {
            assert!(
                matches!(
                    write_error(IssueError::Failed(denied.to_owned()), "7", "pin issues"),
                    IssueError::Failed(why) if why.starts_with("You do not have permission to pin issues")
                ),
                "{denied}"
            );
        }
        assert!(matches!(
            write_error(IssueError::Failed("gh api failed: boom".to_owned()), "7", "x"),
            IssueError::Failed(why) if why == "gh api failed: boom"
        ));
    }

    #[test]
    fn comment_ids_split_and_diffs_ignore_case() {
        assert_eq!(split_comment_id("101:IC_one"), (Some(101), "IC_one"));
        assert_eq!(split_comment_id("IC_one"), (None, "IC_one"));
        let (add, remove) = diff(&strings(&["Bug", "ui"]), &strings(&["bug", "docs"]));
        assert_eq!((add, remove), (strings(&["docs"]), strings(&["ui"])));
    }

    /// A page of [`CHANGED_QUERY`], as `gh api graphql` answers it.
    fn changed_page(numbers: std::ops::RangeInclusive<u64>, next: Option<&str>) -> String {
        let nodes: Vec<Value> = numbers
            .map(|number| {
                json!({
                    "number": number, "title": "Crash", "state": "OPEN", "stateReason": null,
                    "url": format!("https://github.com/o/r/issues/{number}"),
                    "updatedAt": "2026-02-01T00:00:00Z",
                    "createdAt": format!("2026-01-01T{:02}:{:02}:00Z", number / 60, number % 60),
                    "author": { "__typename": "User", "login": "alice" },
                    "labels": { "nodes": [{ "name": "bug", "color": "d73a4a", "description": "" }] },
                    "assignees": { "nodes": [] }
                })
            })
            .collect();
        json!({ "data": { "repository": { "hasIssuesEnabled": true, "issues": {
            "nodes": nodes,
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next }
        } } } })
        .to_string()
    }

    #[tokio::test]
    async fn every_page_of_changed_issues_is_read_and_no_pull_request() -> TestResult {
        let bin = Bin::new()?;
        let program = stub_graphql(
            &bin,
            &changed_page(1..=100, Some("C1")),
            &[("C1", &changed_page(101..=150, None))],
        )?;
        let gh = tracker(&bin, program).with_repo("o/r");
        let changed = gh
            .changed_since(1_767_225_600_999, &CancellationToken::new())
            .await?;
        assert!(changed.sees_label_changes);
        let keys: Vec<String> = changed.issues.iter().map(|i| i.key.clone()).collect();
        let want: Vec<String> = (1..=150).map(|n| n.to_string()).collect();
        assert_eq!(keys, want);
        let first = &changed.issues[0];
        assert_eq!(first.opened_by, Some(IssueUser::named("alice")));
        assert_eq!(first.created_at.as_deref(), Some("2026-01-01T00:01:00Z"));
        assert_eq!(first.labels[0].name, "bug");
        let calls = bin.calls("gh");
        assert_eq!(calls.len(), 2);
        assert!(variables(&calls[0]).contains(&"-f since=2026-01-01T00:00:00Z".to_owned()));
        // `repository.issues` holds issues only; a search or `pullRequests` would not.
        let query = &calls[0][3];
        assert!(query.contains(" issues(first: 100, after: $after, states: [OPEN]"));
        assert!(!query.contains("search(") && !query.contains("pullRequests"));
        Ok(())
    }

    #[tokio::test]
    async fn the_signed_in_account_reads_as_an_author_does() -> TestResult {
        let bin = Bin::new()?;
        let gh = tracker(&bin, stub_graphql(&bin, VIEWER, &[])?).with_repo("o/r");
        let me = gh.signed_in_user(&CancellationToken::new()).await?;
        let author = |kind: &str, login: &str| -> Result<Option<IssueUser>, serde_json::Error> {
            let login: Login =
                serde_json::from_value(json!({ "__typename": kind, "login": login }))?;
            Ok(login.into_author())
        };
        assert_eq!(author("User", "octocat")?, Some(me.clone()));
        // An app of the same name is somebody else.
        let app = author("Bot", "octocat")?.ok_or("an app is an author")?;
        assert_eq!(app.login, "app/octocat");
        assert_ne!(app.id, me.id);
        Ok(())
    }

    #[tokio::test]
    async fn changed_issues_fail_when_issues_are_off_or_a_page_repeats() -> TestResult {
        let off = r#"{"data":{"repository":{"hasIssuesEnabled":false,"issues":{"nodes":[]}}}}"#;
        let again = changed_page(1..=1, Some("C1"));
        for (answer, why) in [
            (off, "disabled issues"),
            (again.as_str(), "same page twice"),
        ] {
            let bin = Bin::new()?;
            let gh = tracker(&bin, stub_graphql(&bin, answer, &[])?).with_repo("o/r");
            let err = gh.changed_since(0, &CancellationToken::new()).await;
            assert!(
                matches!(&err, Err(err) if err.to_string().contains(why)),
                "{err:?}"
            );
        }
        Ok(())
    }
}
