//! GitHub's pull requests over GraphQL (OT plan 01a2b0b6): one search across many repositories of
//! a host, paged, and one repository's newest for the composer's `#` menu. Only the rolled-up
//! state of the checks is asked for: `gh pr list --json statusCheckRollup` reads every check of
//! every pull request, which made GitHub answer 502 for a large repository.

use std::collections::HashMap;

use ot_store::domain::{
    IssueUser, PULL_REQUEST_LIST_LIMIT, PullRequestChecksState, PullRequestFilter, PullRequestSort,
    PullRequestStateFilter, PullRequestVerdict, RepositoryPullRequest, RepositoryPullRequestState,
    pull_request_rank,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::GhTracker;
use super::cli::parse_json;
use super::pull_changes::Changes;
use super::pull_page::{
    PullRequestAskPart, PullRequestPage, PullRequestPageAsk, PullRequestPageFailure,
    PullRequestPageRow, direction, given, given_labels, kept_direct, not_a_position, time_order,
    whole_filter,
};
use super::pulls::Named;
use crate::IssueError;

/// The most results GitHub serves for one search, however many it counts.
const SEARCH_CAP: usize = 1000;

/// What a row is read from. No `contexts`: they are what the listing must not ask for.
const ROW: &str = "fragment Row on PullRequest { number title state isDraft url createdAt updatedAt \
     headRefName baseRefName isCrossRepository reviewDecision author { __typename login } \
     repository { nameWithOwner } labels(first: 100) { nodes { name } } \
     reviewRequests(first: 100) { nodes { requestedReviewer { \
     ... on User { login } ... on Bot { login } ... on Mannequin { login } \
     ... on Team { combinedSlug } } } } \
     commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } }";

/// A page of the open pull requests, latest changed first. Read from the repository and not by a
/// search, whose index lags (one opened just now would be missed for good) and which stops at 1000.
/// It is asked every minute, so it leaves out the checks and reviewers of [`ROW`].
const CHANGED_QUERY: &str = "query($owner: String!, $name: String!, $after: String) { \
     repository(owner: $owner, name: $name) { nameWithOwner \
     pullRequests(first: 100, after: $after, states: [OPEN], \
     orderBy: {field: UPDATED_AT, direction: DESC}) { \
     nodes { number title state isDraft url createdAt updatedAt headRefName baseRefName \
     isCrossRepository author { __typename login } labels(first: 100) { nodes { name } } } \
     pageInfo { hasNextPage endCursor } } } }";

const NAME_QUERY: &str = "query($owner: String!, $name: String!) { \
     repository(owner: $owner, name: $name) { nameWithOwner } }";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
    #[serde(default)]
    page_info: Option<Cursor>,
}

impl<T> Nodes<T> {
    fn into_items(this: Option<Self>) -> impl Iterator<Item = T> {
        this.into_iter().flat_map(|n| n.nodes).flatten()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    is_draft: Option<bool>,
    #[serde(default)]
    url: String,
    created_at: Option<String>,
    updated_at: Option<String>,
    #[serde(default)]
    head_ref_name: String,
    base_ref_name: Option<String>,
    is_cross_repository: Option<bool>,
    review_decision: Option<String>,
    author: Option<Actor>,
    repository: Option<RepositoryName>,
    labels: Option<Nodes<Named>>,
    review_requests: Option<Nodes<ReviewRequest>>,
    commits: Option<Nodes<CommitNode>>,
}

#[derive(Debug, Deserialize)]
struct Actor {
    #[serde(rename = "__typename")]
    kind: Option<String>,
    login: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryName {
    name_with_owner: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewRequest {
    requested_reviewer: Option<Reviewer>,
}

/// A user, or a team by `org/slug`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reviewer {
    login: Option<String>,
    combined_slug: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CommitNode {
    commit: Option<Commit>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Debug, Deserialize)]
struct Rollup {
    state: Option<String>,
}

impl From<Row> for RepositoryPullRequest {
    fn from(raw: Row) -> Self {
        // An app is `app/<name>`, as `gh` prints it: a search by the bare name finds nothing.
        let author = raw.author.and_then(|author| {
            let bot = author.kind.as_deref() == Some("Bot");
            author
                .login
                .map(|login| if bot { format!("app/{login}") } else { login })
        });
        Self {
            number: raw.number,
            title: raw.title,
            state: match raw.state.as_str() {
                "MERGED" => RepositoryPullRequestState::Merged,
                "CLOSED" => RepositoryPullRequestState::Closed,
                _ => RepositoryPullRequestState::Open,
            },
            opened_by: author.clone().map(IssueUser::named),
            author,
            branch: raw.head_ref_name,
            base: raw.base_ref_name.filter(|b| !b.is_empty()),
            url: raw.url,
            created_at: raw.created_at,
            from_fork: raw.is_cross_repository,
            repository_id: None,
            draft: raw.is_draft,
            labels: Nodes::into_items(raw.labels)
                .filter_map(|label| label.name)
                .collect(),
            review_requested: Nodes::into_items(raw.review_requests)
                .filter_map(|r| r.requested_reviewer)
                .filter_map(|r| r.login.or(r.combined_slug))
                .collect(),
            updated_at: raw.updated_at,
            checks: Nodes::into_items(raw.commits)
                .filter_map(|node| node.commit?.status_check_rollup?.state)
                .last()
                .and_then(|state| match state.as_str() {
                    "SUCCESS" => Some(PullRequestChecksState::Passing),
                    "FAILURE" | "ERROR" => Some(PullRequestChecksState::Failing),
                    "PENDING" | "EXPECTED" => Some(PullRequestChecksState::Pending),
                    _ => None,
                }),
            review: match raw.review_decision.as_deref() {
                Some("APPROVED") => Some(PullRequestVerdict::Approved),
                Some("CHANGES_REQUESTED") => Some(PullRequestVerdict::ChangesRequested),
                Some("REVIEW_REQUIRED") => Some(PullRequestVerdict::ReviewRequired),
                _ => None,
            },
        }
    }
}

/// The parts of an answer, each of which may have failed on its own.
#[derive(Debug, Default, Deserialize)]
struct Answer {
    #[serde(default)]
    data: Option<Map<String, Value>>,
    #[serde(default)]
    errors: Vec<AnswerError>,
}

#[derive(Debug, Deserialize)]
struct AnswerError {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    path: Option<Vec<Value>>,
}

impl Answer {
    /// The part `key`, taken out; `None` when GitHub gave none.
    fn take<T: serde::de::DeserializeOwned>(&mut self, key: &str) -> Result<Option<T>, IssueError> {
        let Some(value) = self.data.as_mut().and_then(|data| data.remove(key)) else {
            return Ok(None);
        };
        serde_json::from_value(value)
            .map_err(|err| IssueError::Failed(format!("gh printed something unexpected: {err}")))
    }

    /// Why the part `key` itself is missing.
    fn error(&self, key: &str) -> Option<&AnswerError> {
        self.errors
            .iter()
            .find(|err| matches!(err.path.as_deref(), Some([only]) if only.as_str() == Some(key)))
    }

    /// The failure of the part `key`, which the request cannot do without.
    fn failed(&self, key: &str) -> IssueError {
        let why = self
            .error(key)
            .or_else(|| self.errors.first())
            .map_or("GitHub sent no answer", |err| err.message.as_str());
        IssueError::Failed(format!("gh api graphql failed: {why}"))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    #[serde(default)]
    issue_count: u64,
    page_info: Cursor,
    /// A node that is not a pull request has no fields, and one that could not be read is null.
    #[serde(default)]
    nodes: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    pull_request: Option<Row>,
    pull_requests: Option<Nodes<Row>>,
}

/// Whether `name` is an `owner/name` GitHub could have, and so safe to write in a query as it is.
fn is_repository(name: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    name.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// `value` as a quoted search term. A quote or a backslash would end the quoting early (GitHub
/// reads `\"` as an escape), after which the rest of the text would be qualifiers of its own, so
/// a value that holds one has no term.
fn quoted(value: &str) -> Option<String> {
    let safe = !value
        .chars()
        .any(|c| matches!(c, '"' | '\\') || c.is_control());
    safe.then(|| format!("\"{value}\""))
}

/// The words of `text` as quoted terms, each to be found on its own. GitHub ignores punctuation
/// in a title, so what [`quoted`] cannot take is a gap between words.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\'))
        .filter(|word| word.contains(char::is_alphanumeric))
        .filter_map(quoted)
        .collect()
}

/// The search `ask` makes, without its repositories, and what it leaves out.
fn qualifiers(ask: &PullRequestPageAsk) -> (Vec<String>, Vec<PullRequestAskPart>) {
    let filter = &ask.filter;
    let mut unapplied = Vec::new();
    let mut found = vec!["is:pr".to_owned()];
    match filter.state {
        PullRequestStateFilter::Open => found.push("is:open".to_owned()),
        PullRequestStateFilter::Merged => found.push("is:merged".to_owned()),
        PullRequestStateFilter::Closed => {
            found.extend(["is:closed".to_owned(), "is:unmerged".to_owned()]);
        }
        PullRequestStateFilter::All => {}
    }
    if let Some(author) = given(filter.author.as_deref()) {
        match quoted(author) {
            Some(author) => found.push(format!("author:{author}")),
            None => unapplied.push(PullRequestAskPart::Author),
        }
    }
    if let Some(reviewer) = given(filter.review_requested.as_deref()) {
        // A team is `org/slug`, and has a qualifier of its own.
        let name = if reviewer.contains('/') {
            "team-review-requested"
        } else {
            "review-requested"
        };
        match quoted(reviewer) {
            Some(reviewer) => found.push(format!("{name}:{reviewer}")),
            None => unapplied.push(PullRequestAskPart::ReviewRequested),
        }
    }
    let labels: Option<Vec<String>> = given_labels(filter).into_iter().map(quoted).collect();
    match labels {
        Some(labels) => found.extend(labels.into_iter().map(|label| format!("label:{label}"))),
        None => unapplied.push(PullRequestAskPart::Labels),
    }
    if let Some(checks) = filter.checks {
        // `status:` does not go by the rolled-up state a row shows: `status:pending` also finds
        // pull requests that passed, failed or have no checks (43 of 50 had passed in
        // rust-lang/cargo on 2026-12-28), so the caller still narrows by what the rows say.
        unapplied.push(PullRequestAskPart::Checks);
        found.push(
            match checks {
                PullRequestChecksState::Passing => "status:success",
                PullRequestChecksState::Failing => "status:failure",
                PullRequestChecksState::Pending => "status:pending",
            }
            .to_owned(),
        );
    }
    if let Some(text) = given(filter.text.as_deref()) {
        let words = words(text);
        if words.is_empty() {
            unapplied.push(PullRequestAskPart::Text);
        } else {
            found.extend(words);
            found.push("in:title".to_owned());
        }
    }
    let (sort, order) = time_order(ask);
    if sort != ask.sort {
        unapplied.push(PullRequestAskPart::Order);
    }
    let by = if sort == PullRequestSort::Created {
        "created"
    } else {
        "updated"
    };
    found.push(format!("sort:{by}-{}", direction(order)));
    (found, unapplied)
}

/// How far a search has got: written `served:cursor`.
fn position(ask: &PullRequestPageAsk) -> Result<(usize, Option<&str>), IssueError> {
    let Some(position) = ask.position.as_deref() else {
        return Ok((0, None));
    };
    position
        .split_once(':')
        .and_then(|(served, cursor)| Some((served.parse().ok()?, cursor)))
        .filter(|(served, cursor)| (1..SEARCH_CAP).contains(served) && !cursor.is_empty())
        .map(|(served, cursor)| (served, Some(cursor)))
        .ok_or_else(not_a_position)
}

/// A repository of a search: as it was asked for, and as GitHub calls it now.
#[derive(Clone, Debug)]
struct Asked {
    name: String,
    current: String,
}

impl GhTracker {
    /// The repository as `owner/name`, asked of `gh` when only the checkout names it.
    async fn full_name(&self, cancel: &CancellationToken) -> Result<String, IssueError> {
        if let Some(repo) = &self.repo {
            return Ok(repo.clone());
        }
        let out = self
            .graphql_with(NAME_QUERY, None, None, &[], cancel)
            .await?;
        let mut answer: Answer = parse_json("gh", &out)?;
        answer
            .take::<RepositoryName>("repository")?
            .map(|repository| repository.name_with_owner)
            .ok_or_else(|| answer.failed("repository"))
    }

    /// The repository's newest open pull requests, and the one `number` names whatever its state.
    pub(super) async fn newest_pulls(
        &self,
        number: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let repo = self.full_name(cancel).await?;
        let (owner, name) = repo
            .split_once('/')
            .ok_or_else(|| IssueError::Invalid(format!("{repo} is not a GitHub repository")))?;
        let mut variables = json!({
            "owner": owner, "name": name, "states": ["OPEN"], "first": PULL_REQUEST_LIST_LIMIT,
        });
        let (declared, one) = match number {
            Some(number) => {
                variables["number"] = json!(number);
                (
                    ", $number: Int!",
                    " pullRequest(number: $number) { ...Row }",
                )
            }
            None => ("", ""),
        };
        let query = format!(
            "query($owner: String!, $name: String!, $states: [PullRequestState!], $first: Int!{declared}) {{ \
             repository(owner: $owner, name: $name) {{ nameWithOwner{one} \
             pullRequests(first: $first, states: $states, \
             orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...Row }} }} }} }} {ROW}"
        );
        let answer = self.graphql_partial(&query, variables, cancel).await?;
        let mut answer: Answer = read_answer(answer)?;
        let Some(repository) = answer.take::<Repository>("repository")? else {
            return Err(answer.failed("repository"));
        };
        if repository.pull_requests.is_none() {
            return Err(answer.failed("repository"));
        }
        Ok(Nodes::into_items(repository.pull_requests)
            .chain(repository.pull_request)
            .map(Into::into)
            .collect())
    }

    /// The open pull requests changed at or after `since`. A cursor stays at its place in the order,
    /// so one that closes meanwhile moves no other out of the pages.
    pub(super) async fn fetch_changed(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let repo = self.full_name(cancel).await?;
        let (owner, name) = repo
            .split_once('/')
            .ok_or_else(|| IssueError::Invalid(format!("{repo} is not a GitHub repository")))?;
        let mut changes = Changes::new(since);
        let mut after: Option<String> = None;
        loop {
            let variables = json!({ "owner": owner, "name": name, "after": after });
            let answer = self
                .graphql_partial(CHANGED_QUERY, variables, cancel)
                .await?;
            let mut answer: Answer = read_answer(answer)?;
            let Some(mut page) = answer
                .take::<Repository>("repository")?
                .and_then(|repository| repository.pull_requests)
            else {
                return Err(answer.failed("repository"));
            };
            let next = page
                .page_info
                .take()
                .filter(|info| info.has_next_page)
                .and_then(|info| info.end_cursor);
            let rows = Nodes::into_items(Some(page)).map(Into::into).collect();
            let older = changes.add(rows)?;
            if older || next.is_none() {
                return Ok(changes.finish());
            }
            after = next;
        }
    }

    /// The repository's pull requests whose title holds `text`, in any state, newest first.
    pub(super) async fn titled_pulls(
        &self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let ask = PullRequestPageAsk {
            filter: PullRequestFilter {
                state: PullRequestStateFilter::All,
                text: Some(text.to_owned()),
                ..PullRequestFilter::default()
            },
            sort: PullRequestSort::Created,
            page_size: PULL_REQUEST_LIST_LIMIT,
            ..PullRequestPageAsk::default()
        };
        let page = self.fetch_page(&ask, cancel).await?;
        if let Some(failure) = page.failures.into_iter().next() {
            return Err(IssueError::Failed(failure.reason));
        }
        let ours = page.unapplied.contains(&PullRequestAskPart::Text);
        Ok(page
            .rows
            .into_iter()
            .map(|row| row.pull_request)
            .filter(|pull| !ours || pull_request_rank(pull, text).is_some())
            .collect())
    }

    /// One request for the search and for each repository by itself: a search leaves out a
    /// repository it cannot see without a word.
    async fn search(
        &self,
        search: &str,
        first: usize,
        after: Option<&str>,
        repositories: &[Asked],
        number: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<Answer, IssueError> {
        let mut variables = Map::new();
        variables.insert("q".to_owned(), json!(search));
        variables.insert("first".to_owned(), json!(first));
        variables.insert("after".to_owned(), json!(after));
        let mut declared = "$q: String!, $first: Int!, $after: String".to_owned();
        let mut parts = String::new();
        let one = match number {
            Some(number) => {
                variables.insert("number".to_owned(), json!(number));
                declared.push_str(", $number: Int!");
                " pullRequest(number: $number) { ...Row }"
            }
            None => "",
        };
        for (n, repository) in repositories.iter().enumerate() {
            let (owner, name) = repository
                .current
                .split_once('/')
                .unwrap_or((&repository.current, ""));
            variables.insert(format!("o{n}"), json!(owner));
            variables.insert(format!("n{n}"), json!(name));
            declared.push_str(&format!(", $o{n}: String!, $n{n}: String!"));
            parts.push_str(&format!(
                " r{n}: repository(owner: $o{n}, name: $n{n}) {{ nameWithOwner{one} }}"
            ));
        }
        let query = format!(
            "query({declared}) {{ search(type: ISSUE, query: $q, first: $first, after: $after) {{ \
             issueCount pageInfo {{ hasNextPage endCursor }} nodes {{ ...Row }} }}{parts} }} {ROW}"
        );
        read_answer(
            self.graphql_partial(&query, Value::Object(variables), cancel)
                .await?,
        )
    }

    pub(super) async fn fetch_page(
        &self,
        ask: &PullRequestPageAsk,
        cancel: &CancellationToken,
    ) -> Result<PullRequestPage, IssueError> {
        let (served, after) = position(ask)?;
        let first = ask.size().min(SEARCH_CAP - served);
        let named = !ask.repositories.is_empty();
        let mut names = if named {
            ask.repositories.clone()
        } else {
            vec![self.full_name(cancel).await?]
        };
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| seen.insert(name.to_lowercase()));
        let (good, bad): (Vec<String>, Vec<String>) =
            names.into_iter().partition(|name| is_repository(name));
        let mut failures: Vec<PullRequestPageFailure> = bad
            .into_iter()
            .map(|repository| PullRequestPageFailure {
                reason: format!("{repository} is not a GitHub repository"),
                repository,
            })
            .collect();
        let (qualifiers, unapplied) = qualifiers(ask);
        if good.is_empty() {
            return Ok(PullRequestPage {
                unapplied,
                failures,
                ..PullRequestPage::default()
            });
        }
        let mut repositories: Vec<Asked> = good
            .into_iter()
            .map(|name| Asked {
                current: name.clone(),
                name,
            })
            .collect();
        let number = ask.number();
        let (mut answer, read) = loop {
            let mut search = qualifiers.join(" ");
            for repository in &repositories {
                search.push_str(&format!(" repo:{}", repository.current));
            }
            let mut answer = self
                .search(&search, first, after, &repositories, number, cancel)
                .await?;
            let mut read: Vec<Option<Repository>> = Vec::with_capacity(repositories.len());
            for n in 0..repositories.len() {
                read.push(answer.take(&format!("r{n}"))?);
            }
            // A search does not follow a rename, though the repository itself does: search again
            // under the names they have now. Only once, since a name GitHub gave is current.
            let mut renamed = false;
            for (repository, read) in repositories.iter_mut().zip(&read) {
                if let Some(read) = read
                    && !read
                        .name_with_owner
                        .eq_ignore_ascii_case(&repository.current)
                    && repository.current == repository.name
                    && is_repository(&read.name_with_owner)
                {
                    repository.current.clone_from(&read.name_with_owner);
                    renamed = true;
                }
            }
            if !renamed {
                break (answer, read);
            }
        };

        let mut direct = Vec::new();
        for (n, (repository, read)) in repositories.iter().zip(read).enumerate() {
            match read {
                Some(read) => direct.extend(
                    read.pull_request
                        .map(|row| (repository.name.clone(), RepositoryPullRequest::from(row))),
                ),
                None => failures.push(PullRequestPageFailure {
                    repository: repository.name.clone(),
                    reason: match answer.error(&format!("r{n}")) {
                        Some(err) if err.kind.as_deref() != Some("NOT_FOUND") => {
                            err.message.clone()
                        }
                        _ => format!(
                            "GitHub has no repository {}, or this account cannot see it",
                            repository.current
                        ),
                    },
                }),
            }
        }
        let Some(search) = answer.take::<Search>("search")? else {
            return Err(answer.failed("search"));
        };

        let asked_as: HashMap<String, &str> = repositories
            .iter()
            .rev()
            .map(|r| (r.current.to_lowercase(), r.name.as_str()))
            .collect();
        let row = |repository: &str, pull_request| PullRequestPageRow {
            repository: named.then(|| repository.to_owned()),
            pull_request,
        };
        let served = served + search.nodes.len();
        let mut rows = Vec::new();
        // What the number names counts with the search's own, unless the search found it too (its
        // title holds the number). It is given on the first page only.
        let mut extra = 0;
        for (repository, pull) in direct {
            for pull in kept_direct(vec![pull], ask, &unapplied) {
                if !pull.title.contains(&pull.number.to_string()) {
                    extra += 1;
                }
                if ask.position.is_none() {
                    rows.push(row(&repository, pull));
                }
            }
        }
        for node in search.nodes {
            if node.get("number").is_none() {
                continue;
            }
            let raw: Row = serde_json::from_value(node).map_err(|err| {
                IssueError::Failed(format!("gh printed something unexpected: {err}"))
            })?;
            if Some(raw.number) == number {
                continue;
            }
            let repository = raw
                .repository
                .as_ref()
                .and_then(|r| asked_as.get(&r.name_with_owner.to_lowercase()));
            // Nothing from a repository that was not asked for is ever shown.
            if let Some(repository) = repository {
                rows.push(row(repository, raw.into()));
            }
        }
        let next = search
            .page_info
            .end_cursor
            .filter(|_| search.page_info.has_next_page && served < SEARCH_CAP)
            .map(|cursor| format!("{served}:{cursor}"));
        Ok(PullRequestPage {
            capped: next.is_none() && served >= SEARCH_CAP && search.issue_count > served as u64,
            rows,
            next,
            total: whole_filter(&unapplied).then_some(search.issue_count + extra),
            unapplied,
            failures,
        })
    }
}

fn read_answer(answer: Value) -> Result<Answer, IssueError> {
    serde_json::from_value(answer)
        .map_err(|err| IssueError::Failed(format!("gh printed something unexpected: {err}")))
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{PullRequestSortOrder, apply_pull_request_filter};

    use super::super::cli::stub::Bin;
    use super::*;
    use crate::PullRequestSource as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Real answers to [`cases`], asked of `cli/cli` and `rust-lang/cargo` on 2026-12-28:
    /// `{case: {q, answer}}`.
    const RECORDED: &str = include_str!("pull_fixtures/github_search.json");
    const REPOSITORIES: [&str; 2] = ["cli/cli", "rust-lang/cargo"];

    fn ask(change: impl FnOnce(&mut PullRequestPageAsk)) -> PullRequestPageAsk {
        let mut ask = PullRequestPageAsk {
            page_size: 2,
            repositories: REPOSITORIES.map(str::to_owned).to_vec(),
            ..PullRequestPageAsk::default()
        };
        change(&mut ask);
        ask
    }

    /// Every state, sort and filter, and the qualifiers each is asked with.
    fn cases() -> Vec<(&'static str, PullRequestPageAsk, &'static str)> {
        use PullRequestSortOrder::Ascending;
        use PullRequestStateFilter::{All, Closed, Merged};
        let text = |text: &str| Some(text.to_owned());
        vec![
            ("open", ask(|_| {}), "is:open sort:updated-desc"),
            (
                "merged",
                ask(|a| a.filter.state = Merged),
                "is:merged sort:updated-desc",
            ),
            (
                "closed",
                ask(|a| a.filter.state = Closed),
                "is:closed is:unmerged sort:updated-desc",
            ),
            ("all", ask(|a| a.filter.state = All), "sort:updated-desc"),
            (
                "updated-asc",
                ask(|a| a.order = Ascending),
                "is:open sort:updated-asc",
            ),
            (
                "created-desc",
                ask(|a| a.sort = PullRequestSort::Created),
                "is:open sort:created-desc",
            ),
            (
                "created-asc",
                ask(|a| (a.sort, a.order) = (PullRequestSort::Created, Ascending)),
                "is:open sort:created-asc",
            ),
            (
                "number",
                ask(|a| a.sort = PullRequestSort::Number),
                "is:open sort:created-desc",
            ),
            (
                "title",
                ask(|a| (a.sort, a.order) = (PullRequestSort::Title, Ascending)),
                "is:open sort:updated-desc",
            ),
            (
                "author",
                ask(|a| a.filter.author = text("app/dependabot")),
                "is:open author:\"app/dependabot\" sort:updated-desc",
            ),
            (
                "review-requested",
                ask(|a| a.filter.review_requested = text("weihanglo")),
                "is:open review-requested:\"weihanglo\" sort:updated-desc",
            ),
            (
                "team-review-requested",
                ask(|a| a.filter.review_requested = text("cli/code-reviewers")),
                "is:open team-review-requested:\"cli/code-reviewers\" sort:updated-desc",
            ),
            (
                "labels",
                ask(|a| a.filter.labels = vec!["external".to_owned(), "needs-triage".to_owned()]),
                "is:open label:\"external\" label:\"needs-triage\" sort:updated-desc",
            ),
            (
                "passing",
                ask(|a| a.filter.checks = Some(PullRequestChecksState::Passing)),
                "is:open status:success sort:updated-desc",
            ),
            (
                "failing",
                ask(|a| a.filter.checks = Some(PullRequestChecksState::Failing)),
                "is:open status:failure sort:updated-desc",
            ),
            (
                "pending",
                ask(|a| {
                    a.filter.state = All;
                    a.filter.checks = Some(PullRequestChecksState::Pending);
                }),
                "status:pending sort:updated-desc",
            ),
            (
                "text",
                ask(|a| {
                    a.filter.state = All;
                    a.filter.text = text("fix auth");
                }),
                "\"fix\" \"auth\" in:title sort:updated-desc",
            ),
        ]
    }

    /// A tracker whose `gh` runs `script`.
    fn gh(bin: &Bin, script: &str) -> std::io::Result<GhTracker> {
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None);
        tracker.gh = bin.stub("gh", script)?.into_os_string();
        Ok(tracker)
    }

    fn print(answer: &Value) -> String {
        format!("cat <<'JSON'\n{answer}\nJSON\n")
    }

    fn node(repository: &str, number: u64, title: &str) -> Value {
        json!({
            "number": number, "title": title, "state": "OPEN",
            "repository": {"nameWithOwner": repository},
        })
    }

    fn search(count: u64, cursor: Option<&str>, nodes: Vec<Value>) -> Value {
        json!({
            "issueCount": count, "nodes": nodes,
            "pageInfo": {"hasNextPage": cursor.is_some(), "endCursor": cursor},
        })
    }

    fn rows(page: &PullRequestPage) -> Vec<(&str, u64)> {
        page.rows
            .iter()
            .map(|r| {
                (
                    r.repository.as_deref().unwrap_or("-"),
                    r.pull_request.number,
                )
            })
            .collect()
    }

    /// The bodies sent to a stub, in order.
    fn sent(bin: &Bin) -> Result<Vec<Value>, serde_json::Error> {
        serde_json::Deserializer::from_str(&bin.stdin("gh"))
            .into_iter()
            .collect()
    }

    #[tokio::test]
    async fn every_state_sort_and_filter_is_one_search_of_both_repositories() -> TestResult {
        let recorded: HashMap<String, Value> = serde_json::from_str(RECORDED)?;
        for (case, ask, qualifiers) in cases() {
            let recorded = recorded.get(case).ok_or(case)?;
            let bin = Bin::new()?;
            let tracker = gh(&bin, &print(&recorded["answer"]))?;
            let page = tracker
                .pull_request_page(&ask, &CancellationToken::new())
                .await?;
            let sent = sent(&bin)?;
            assert_eq!(sent.len(), 1, "{case}");
            assert_eq!(
                sent[0]["variables"]["q"],
                format!("is:pr {qualifiers} repo:cli/cli repo:rust-lang/cargo"),
                "{case}"
            );
            // The answer is to this very search.
            assert_eq!(sent[0]["variables"]["q"], recorded["q"], "{case}");
            assert!(
                !sent[0]["query"].to_string().contains("contexts"),
                "only the rolled-up state is asked for"
            );
            let nodes = recorded["answer"]["data"]["search"]["nodes"]
                .as_array()
                .ok_or(case)?;
            assert_eq!(page.rows.len(), nodes.len(), "{case}");
            assert!(page.failures.is_empty(), "{case}");
            assert_eq!(
                page.unapplied,
                match case {
                    "number" | "title" => vec![PullRequestAskPart::Order],
                    "passing" | "failing" | "pending" => vec![PullRequestAskPart::Checks],
                    _ => vec![],
                },
                "{case}"
            );
            assert_eq!(page.total.is_none(), ask.filter.checks.is_some(), "{case}");
            // What the caller is left to do gives what the whole filter and order would.
            let loaded: Vec<_> = page.rows.iter().map(|r| r.pull_request.clone()).collect();
            let mut narrowed = apply_pull_request_filter(
                loaded.clone(),
                &page.leftover(&ask.filter),
                ask.sort,
                ask.order,
            );
            if case == "team-review-requested" {
                assert!(narrowed.is_empty());
            }
            if page.unapplied.is_empty() {
                assert_eq!(narrowed, loaded, "{case} is in order");
            }
            let whole = apply_pull_request_filter(loaded, &ask.filter, ask.sort, ask.order);
            narrowed.retain(|pull| !whole.contains(pull));
            assert!(narrowed.is_empty(), "{case} let through {narrowed:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn typed_text_cannot_change_what_is_searched() -> TestResult {
        let bin = Bin::new()?;
        let tracker = gh(
            &bin,
            &print(&json!({"data": {
                // Were a query ever widened, rows of other repositories are still not shown.
                "search": search(2, None, vec![node("o/r", 1, "a"), node("other/x", 2, "b")]),
                "r0": {"nameWithOwner": "o/r"},
            }})),
        )?;
        let cancel = CancellationToken::new();
        let of = |filter| PullRequestPageAsk {
            filter,
            repositories: vec!["o/r".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let text = of(PullRequestFilter {
            text: Some(r#"crash" repo:other/x \" is:closed OR"#.to_owned()),
            ..PullRequestFilter::default()
        });
        let page = tracker.pull_request_page(&text, &cancel).await?;
        assert_eq!(rows(&page), [("o/r", 1)]);

        // A name or label that cannot be quoted is not sent, and is left for the caller.
        let names = of(PullRequestFilter {
            author: Some("me\" repo:other/x".to_owned()),
            review_requested: Some("me\\".to_owned()),
            labels: vec!["a\"b".to_owned()],
            text: Some("\" - \"".to_owned()),
            ..PullRequestFilter::default()
        });
        let page = tracker.pull_request_page(&names, &cancel).await?;
        assert_eq!(page.leftover(&names.filter).author, names.filter.author);
        assert_eq!(page.unapplied.len(), 4);
        assert_eq!(page.total, None);

        // A label that reads as a qualifier is one quoted label; a repository must be a name.
        let mut label = of(PullRequestFilter {
            labels: vec!["repo:other/x".to_owned()],
            ..PullRequestFilter::default()
        });
        label.repositories.push("o/r repo:other/x".to_owned());
        let page = tracker.pull_request_page(&label, &cancel).await?;
        assert_eq!(page.failures[0].repository, "o/r repo:other/x");

        let searches: Vec<Value> = sent(&bin)?
            .into_iter()
            .map(|body| body["variables"]["q"].clone())
            .collect();
        assert_eq!(
            searches,
            [
                "is:pr is:open \"crash\" \"repo:other/x\" \"is:closed\" \"OR\" in:title \
                 sort:updated-desc repo:o/r",
                "is:pr is:open sort:updated-desc repo:o/r",
                "is:pr is:open label:\"repo:other/x\" sort:updated-desc repo:o/r",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_the_search_leaves_out_is_a_failure() -> TestResult {
        let bin = Bin::new()?;
        let answer = json!({
            "data": {
                "search": search(1, None, vec![node("o/r", 1, "a")]),
                "r0": {"nameWithOwner": "o/r"}, "r1": null, "r2": null,
            },
            "errors": [
                {"type": "NOT_FOUND", "path": ["r1"],
                 "message": "Could not resolve to a Repository with the name 'o/gone'."},
                {"type": "FORBIDDEN", "path": ["r2"],
                 "message": "Resource protected by organization SAML enforcement."},
            ],
        });
        // `gh` prints the answer and exits non-zero, as it does for any error in one.
        let failing = "echo 'gh: Could not resolve to a Repository' >&2; exit 1";
        let tracker = gh(&bin, &format!("{}{failing}", print(&answer)))?;
        let cancel = CancellationToken::new();
        let ask = PullRequestPageAsk {
            repositories: ["o/r", "o/gone", "corp/app"].map(str::to_owned).to_vec(),
            ..PullRequestPageAsk::default()
        };
        let page = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!(rows(&page), [("o/r", 1)]);
        let failures: Vec<_> = page
            .failures
            .iter()
            .map(|f| (f.repository.as_str(), f.reason.as_str()))
            .collect();
        assert_eq!(
            failures,
            [
                (
                    "o/gone",
                    "GitHub has no repository o/gone, or this account cannot see it"
                ),
                (
                    "corp/app",
                    "Resource protected by organization SAML enforcement."
                ),
            ]
        );

        // With nothing to show, the whole page fails.
        let none = json!({"data": {"search": null}, "errors": [{"message": "Something broke"}]});
        for script in [
            format!("{}{failing}", print(&none)),
            "echo '<html>'; echo 'gh: HTTP 502' >&2; exit 1".to_owned(),
        ] {
            let page = gh(&bin, &script)?.pull_request_page(&ask, &cancel).await;
            assert!(matches!(page, Err(IssueError::Failed(_))), "{page:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_renamed_repository_is_searched_under_its_new_name() -> TestResult {
        let bin = Bin::new()?;
        let answer = json!({"data": {
            "search": search(1, None, vec![node("jestjs/jest", 7, "a")]),
            "r0": {"nameWithOwner": "jestjs/jest"},
        }});
        let tracker = gh(&bin, &print(&answer))?;
        let ask = PullRequestPageAsk {
            repositories: vec!["facebook/jest".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let page = tracker
            .pull_request_page(&ask, &CancellationToken::new())
            .await?;
        // Under the name it was asked for by.
        assert_eq!(rows(&page), [("facebook/jest", 7)]);
        let sent = sent(&bin)?;
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[1]["variables"]["q"],
            "is:pr is:open sort:updated-desc repo:jestjs/jest"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_old_open_pull_request_is_found_by_paging() -> TestResult {
        let bin = Bin::new()?;
        // 120 open ones, the last the oldest, 50 to a page.
        let page_of = |from: u64, cursor: Option<&str>| {
            let nodes = (from..(from + 50).min(120))
                .map(|n| node("o/r", 1000 - n, "t"))
                .collect();
            print(&json!({"data": {
                "search": search(120, cursor, nodes), "r0": {"nameWithOwner": "o/r"},
            }}))
        };
        let script = format!(
            "if grep -q '\"after\":\"c2\"' \"$0.stdin\"; then {}\nelif grep -q '\"after\":\"c1\"' \
             \"$0.stdin\"; then {}\nelse {}\nfi",
            page_of(100, None),
            page_of(50, Some("c2")),
            page_of(0, Some("c1")),
        );
        let tracker = gh(&bin, &script)?.with_repo("o/r");
        let cancel = CancellationToken::new();
        let mut ask = PullRequestPageAsk::default();
        let mut found = Vec::new();
        loop {
            let page = tracker.pull_request_page(&ask, &cancel).await?;
            assert_eq!((page.total, page.capped), (Some(120), false));
            found.extend(page.rows.iter().map(|r| r.pull_request.number));
            ask.position = page.next;
            if ask.position.is_none() {
                break;
            }
        }
        assert_eq!(found.len(), 120);
        assert_eq!(found.last(), Some(&881));
        for body in sent(&bin)? {
            assert_eq!(
                body["variables"]["q"],
                "is:pr is:open sort:updated-desc repo:o/r"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_search_stops_at_the_thousand_github_serves() -> TestResult {
        let bin = Bin::new()?;
        let nodes = (1..=20).map(|n| node("o/r", n, "t")).collect();
        let tracker = gh(
            &bin,
            &print(&json!({"data": {
                "search": search(4971, Some("end"), nodes), "r0": {"nameWithOwner": "o/r"},
            }})),
        )?
        .with_repo("o/r");
        let cancel = CancellationToken::new();
        let at = |position: &str| PullRequestPageAsk {
            position: Some(position.to_owned()),
            ..PullRequestPageAsk::default()
        };
        let page = tracker.pull_request_page(&at("980:c"), &cancel).await?;
        assert_eq!(
            (page.next, page.capped, page.total),
            (None, true, Some(4971))
        );
        // Only what is left of the thousand is asked for.
        assert_eq!(sent(&bin)?[0]["variables"]["first"], 20);
        for position in ["", "50", "0:c", "1000:c", "50:"] {
            let page = tracker.pull_request_page(&at(position), &cancel).await;
            assert!(matches!(page, Err(IssueError::Invalid(_))), "{page:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_typed_number_is_asked_for_in_each_repository() -> TestResult {
        let bin = Bin::new()?;
        let mut merged = node("o/b", 42, "Merged long ago");
        merged["state"] = json!("MERGED");
        let tracker = gh(
            &bin,
            &print(&json!({"data": {
                "search": search(2, Some("c"), vec![
                    node("o/a", 50, "Fix 42 things"), node("o/a", 42, "Part 42"),
                ]),
                "r0": {"nameWithOwner": "o/a", "pullRequest": node("o/a", 42, "Part 42")},
                "r1": {"nameWithOwner": "o/b", "pullRequest": merged},
            }})),
        )?;
        let cancel = CancellationToken::new();
        let mut ask = PullRequestPageAsk {
            filter: PullRequestFilter {
                text: Some("#42".to_owned()),
                state: PullRequestStateFilter::All,
                ..PullRequestFilter::default()
            },
            repositories: vec!["o/a".to_owned(), "o/b".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let page = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!(rows(&page), [("o/a", 42), ("o/b", 42), ("o/a", 50)]);
        assert_eq!(page.total, Some(3));
        assert_eq!(sent(&bin)?[0]["variables"]["number"], 42);
        // Not again on a later page.
        ask.position = page.next;
        let second = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!(rows(&second), [("o/a", 50)]);
        // The other filters hold for it too.
        ask.position = None;
        ask.filter.state = PullRequestStateFilter::Open;
        let open = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!(rows(&open), [("o/a", 42), ("o/a", 50)]);
        Ok(())
    }
}
