//! One page of a listing of pull requests, filtered and ordered by the forge (OT plan 01a2b0b6):
//! what is asked, what comes back, and how GitLab, Forgejo (and Gitea) and Azure DevOps page one
//! repository. GitHub, which searches many repositories at once, is in `pull_search`.
//!
//! A forge that cannot apply a filter or an order says so ([`PullRequestPage::unapplied`]), and
//! the caller applies it to what it loaded.

use ot_store::domain::{
    ForgeKind, PULL_REQUEST_LIST_LIMIT, PullRequestFilter, PullRequestQuery, PullRequestSort,
    PullRequestSortOrder, PullRequestStateFilter, RepositoryPullRequest, apply_pull_request_filter,
};
use tokio_util::sync::CancellationToken;

use super::cli::parse_json;
use super::gitlab::encode;
use super::pulls::{AzPull, GlabPull, TEA_PAGE, TeaPull, if_found};
use super::{AzureTracker, ForgejoTracker, GlabTracker};
use crate::IssueError;

/// How many pull requests a page holds unless asked otherwise.
pub const PULL_REQUEST_PAGE_SIZE: usize = 50;

/// What one page is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestPageAsk {
    /// What to keep. Its `repository_ids` are the caller's to resolve and are ignored here.
    pub filter: PullRequestFilter,
    pub sort: PullRequestSort,
    pub order: PullRequestSortOrder,
    /// At most this many, 1 to [`PULL_REQUEST_LIST_LIMIT`]. A later page keeps the size the first
    /// was asked with where the forge counts in pages.
    pub page_size: usize,
    /// Where to go on from: [`PullRequestPage::next`] of the page before, `None` for the first.
    pub position: Option<String>,
    /// The repositories to list, by path (`owner/name`); none means the source's own. Only a
    /// source whose [`PullRequestScope::searches_many`] takes more than one, all on its host.
    pub repositories: Vec<String>,
}

impl Default for PullRequestPageAsk {
    fn default() -> Self {
        Self {
            filter: PullRequestFilter::default(),
            sort: PullRequestSort::default(),
            order: PullRequestSortOrder::default(),
            page_size: PULL_REQUEST_PAGE_SIZE,
            position: None,
            repositories: Vec::new(),
        }
    }
}

impl PullRequestPageAsk {
    /// The page size, within what every forge allows.
    pub(crate) fn size(&self) -> usize {
        self.page_size.clamp(1, PULL_REQUEST_LIST_LIMIT)
    }

    /// The number typed as the filter's text, with or without `#`.
    pub(crate) fn number(&self) -> Option<u64> {
        match PullRequestQuery::parse(self.filter.text.as_deref().unwrap_or_default()) {
            PullRequestQuery::Number(number) => Some(number),
            _ => None,
        }
    }

    /// The one repository asked for, on a forge that lists one at a time.
    fn one_repository(&self, forge: ForgeKind) -> Result<Option<String>, IssueError> {
        match self.repositories.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(one.clone())),
            _ => Err(IssueError::Invalid(format!(
                "{} lists the pull requests of one repository at a time",
                forge.display_name()
            ))),
        }
    }
}

/// A part of an ask a forge could not apply, or applied its own way so that the rows still need
/// narrowing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PullRequestAskPart {
    State,
    Author,
    ReviewRequested,
    Labels,
    Text,
    Checks,
    /// The sort and its direction.
    Order,
}

/// A row of a page, and the repository it is in as the ask named it (`None` when it named none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestPageRow {
    pub repository: Option<String>,
    pub pull_request: RepositoryPullRequest,
}

/// A repository of the ask that could not be read, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestPageFailure {
    pub repository: String,
    pub reason: String,
}

/// One page of a listing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PullRequestPage {
    /// In the order asked for (see [`Self::unapplied`]), except that the pull request a typed
    /// number names comes first on the first page.
    pub rows: Vec<PullRequestPageRow>,
    /// Where the next page starts; `None` when this is the last.
    pub next: Option<String>,
    /// How many the whole filter finds, when the forge gives a count and applied all of it.
    pub total: Option<u64>,
    /// What the forge could not apply: the rows still hold what these would leave out, and are
    /// in another order when [`PullRequestAskPart::Order`] is here.
    pub unapplied: Vec<PullRequestAskPart>,
    /// The forge serves no more than this although the filter finds more (GitHub's search stops
    /// at 1000 results).
    pub capped: bool,
    /// Repositories that could not be read, while the others could.
    pub failures: Vec<PullRequestPageFailure>,
}

impl PullRequestPage {
    /// `filter` with only the parts the forge did not apply, for narrowing the loaded rows. What
    /// the forge applied must not be applied again: it matches some things its own way (a review
    /// asked of the person's team, a word's other forms).
    #[must_use]
    pub fn leftover(&self, filter: &PullRequestFilter) -> PullRequestFilter {
        only(filter, |part| self.unapplied.contains(&part))
    }
}

/// Where a repository's pull requests are, for asking the repositories of one host together.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PullRequestScope {
    pub forge: ForgeKind,
    /// The forge's host, in lower case (`github.com`).
    pub host: String,
    /// The repository's path there (`owner/name`), as [`PullRequestPageAsk::repositories`] takes.
    pub repository: String,
}

impl PullRequestScope {
    /// Whether one ask may name several repositories of this host.
    #[must_use]
    pub fn searches_many(&self) -> bool {
        self.forge == ForgeKind::GitHub
    }
}

/// `filter` with only the parts `keep` picks.
fn only(
    filter: &PullRequestFilter,
    keep: impl Fn(PullRequestAskPart) -> bool,
) -> PullRequestFilter {
    use PullRequestAskPart::{Author, Checks, Labels, ReviewRequested, State, Text};
    PullRequestFilter {
        state: if keep(State) {
            filter.state
        } else {
            PullRequestStateFilter::All
        },
        author: filter.author.clone().filter(|_| keep(Author)),
        review_requested: filter
            .review_requested
            .clone()
            .filter(|_| keep(ReviewRequested)),
        repository_ids: Vec::new(),
        labels: if keep(Labels) {
            filter.labels.clone()
        } else {
            Vec::new()
        },
        text: filter.text.clone().filter(|_| keep(Text)),
        checks: filter.checks.filter(|_| keep(Checks)),
    }
}

/// A text of the filter, trimmed; `None` when it is blank.
pub(super) fn given(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// The labels of the filter that are not blank.
pub(super) fn given_labels(filter: &PullRequestFilter) -> Vec<&str> {
    filter
        .labels
        .iter()
        .filter_map(|label| given(Some(label)))
        .collect()
}

/// The order a forge that only orders by time lists in: by number is as they were opened, and by
/// title the latest changed, which the caller then orders itself.
pub(super) fn time_order(ask: &PullRequestPageAsk) -> (PullRequestSort, PullRequestSortOrder) {
    match ask.sort {
        PullRequestSort::Updated | PullRequestSort::Created => (ask.sort, ask.order),
        PullRequestSort::Number => (PullRequestSort::Created, ask.order),
        PullRequestSort::Title => (PullRequestSort::Updated, PullRequestSortOrder::Descending),
    }
}

/// Those of `direct` (asked for by the number typed) that the rest of the filter keeps, in order.
/// What the forge could not apply is left for the caller, as in the other rows.
pub(super) fn kept_direct(
    direct: Vec<RepositoryPullRequest>,
    ask: &PullRequestPageAsk,
    unapplied: &[PullRequestAskPart],
) -> Vec<RepositoryPullRequest> {
    let rest = only(&ask.filter, |part| {
        part != PullRequestAskPart::Text && !unapplied.contains(&part)
    });
    apply_pull_request_filter(direct, &rest, ask.sort, ask.order)
}

/// Whether the forge applied the whole filter (the order aside), so its count is the filter's.
pub(super) fn whole_filter(unapplied: &[PullRequestAskPart]) -> bool {
    unapplied
        .iter()
        .all(|part| *part == PullRequestAskPart::Order)
}

pub(super) fn not_a_position() -> IssueError {
    IssueError::Invalid("That is not a place in this list: load it again".to_owned())
}

/// Where a forge that counts in pages is: written `page:size:served`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PageAt {
    /// Counting from 1.
    page: usize,
    size: usize,
    /// How many the pages before held.
    served: usize,
}

impl PageAt {
    pub(super) fn of(ask: &PullRequestPageAsk, max_size: usize) -> Result<Self, IssueError> {
        let Some(position) = &ask.position else {
            return Ok(Self {
                page: 1,
                size: ask.size().min(max_size),
                served: 0,
            });
        };
        let parts: Option<Vec<usize>> = position.split(':').map(|n| n.parse().ok()).collect();
        match parts.as_deref() {
            Some(&[page, size, served])
                if (2..1_000_000).contains(&page)
                    && (1..=max_size).contains(&size)
                    && served < 100_000_000 =>
            {
                Ok(Self { page, size, served })
            }
            _ => Err(not_a_position()),
        }
    }

    /// The position after this page, which held `held`.
    pub(super) fn after(self, held: usize) -> String {
        format!("{}:{}:{}", self.page + 1, self.size, self.served + held)
    }
}

/// What a forge that lists one repository found.
struct Found {
    /// The pull request the typed number names, asked for on the first page.
    direct: Option<RepositoryPullRequest>,
    listed: Vec<RepositoryPullRequest>,
    next: Option<String>,
    total: Option<u64>,
    unapplied: Vec<PullRequestAskPart>,
}

impl Found {
    fn into_page(self, ask: &PullRequestPageAsk, repository: Option<&str>) -> PullRequestPage {
        let number = ask.number();
        let direct = kept_direct(self.direct.into_iter().collect(), ask, &self.unapplied);
        let rows = direct
            .into_iter()
            // The first page has already settled the pull request the number names.
            .chain(
                self.listed
                    .into_iter()
                    .filter(|pull| Some(pull.number) != number),
            )
            .map(|pull_request| PullRequestPageRow {
                repository: repository.map(str::to_owned),
                pull_request,
            })
            .collect();
        PullRequestPage {
            rows,
            next: self.next,
            total: self
                .total
                .filter(|_| number.is_none() && whole_filter(&self.unapplied)),
            unapplied: self.unapplied,
            capped: false,
            failures: Vec::new(),
        }
    }
}

/// The value of the header `name` among a response's headers.
pub(super) fn header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

impl GlabTracker {
    /// GitLab filters by everything but a merge request's pipeline, and orders by title too.
    pub(super) async fn fetch_page(
        &self,
        ask: &PullRequestPageAsk,
        cancel: &CancellationToken,
    ) -> Result<PullRequestPage, IssueError> {
        let repository = ask.one_repository(ForgeKind::GitLab)?;
        let at = PageAt::of(ask, PULL_REQUEST_LIST_LIMIT)?;
        let (endpoint, unapplied) = gitlab_endpoint(ask, at);
        let number = ask.number().filter(|_| at.page == 1);
        let direct = async {
            let Some(number) = number else {
                return Ok(None);
            };
            let endpoint = format!("projects/:fullpath/merge_requests/{number}");
            if_found(self.get_json(&endpoint, cancel).await)?
                .map(|out| parse_json::<GlabPull>("glab", &out).map(Into::into))
                .transpose()
        };
        let (direct, (headers, body)) =
            tokio::try_join!(direct, self.get_with_headers(&endpoint, cancel))?;
        let listed: Vec<GlabPull> = parse_json("glab", &body)?;
        let more = match header(&headers, "x-next-page") {
            Some(next) => !next.is_empty(),
            None => listed.len() >= at.size,
        };
        Ok(Found {
            direct,
            next: more.then(|| at.after(listed.len())),
            listed: listed.into_iter().map(Into::into).collect(),
            // Left out by GitLab when there are more than 10 000.
            total: header(&headers, "x-total").and_then(|total| total.parse().ok()),
            unapplied,
        }
        .into_page(ask, repository.as_deref()))
    }
}

/// The merge request listing for `ask`, and what GitLab cannot apply of it.
fn gitlab_endpoint(ask: &PullRequestPageAsk, at: PageAt) -> (String, Vec<PullRequestAskPart>) {
    let mut unapplied = Vec::new();
    let filter = &ask.filter;
    let state = match filter.state {
        PullRequestStateFilter::Open => "opened",
        PullRequestStateFilter::Merged => "merged",
        PullRequestStateFilter::Closed => "closed",
        PullRequestStateFilter::All => "all",
    };
    let (order_by, order) = match ask.sort {
        PullRequestSort::Title => ("title", ask.order),
        _ => match time_order(ask) {
            (PullRequestSort::Created, order) => ("created_at", order),
            (_, order) => ("updated_at", order),
        },
    };
    let mut endpoint = format!(
        "projects/:fullpath/merge_requests?state={state}&page={}&per_page={}\
         &order_by={order_by}&sort={}",
        at.page,
        at.size,
        direction(order)
    );
    if let Some(author) = given(filter.author.as_deref()) {
        endpoint.push_str(&format!("&author_username={}", encode(author)));
    }
    if let Some(reviewer) = given(filter.review_requested.as_deref()) {
        endpoint.push_str(&format!("&reviewer_username={}", encode(reviewer)));
    }
    let labels = given_labels(filter);
    // A comma would make two labels of one, and None and Any are words GitLab reads as filters.
    let special = |label: &&str| {
        label.contains(',')
            || label.eq_ignore_ascii_case("none")
            || label.eq_ignore_ascii_case("any")
    };
    if labels.iter().any(special) {
        unapplied.push(PullRequestAskPart::Labels);
    } else if !labels.is_empty() {
        let labels: Vec<String> = labels.into_iter().map(encode).collect();
        endpoint.push_str(&format!("&labels={}", labels.join(",")));
    }
    if let Some(text) = given(filter.text.as_deref()) {
        endpoint.push_str(&format!("&in=title&search={}", encode(text)));
    }
    if filter.checks.is_some() {
        unapplied.push(PullRequestAskPart::Checks);
    }
    if ask.sort == PullRequestSort::Number {
        unapplied.push(PullRequestAskPart::Order);
    }
    (endpoint, unapplied)
}

pub(super) fn direction(order: PullRequestSortOrder) -> &'static str {
    match order {
        PullRequestSortOrder::Ascending => "asc",
        PullRequestSortOrder::Descending => "desc",
    }
}

/// The parts of `filter` that ask for something, of those `parts` names.
fn asked(filter: &PullRequestFilter, parts: &[PullRequestAskPart]) -> Vec<PullRequestAskPart> {
    parts
        .iter()
        .copied()
        .filter(|part| match part {
            PullRequestAskPart::State => filter.state != PullRequestStateFilter::All,
            PullRequestAskPart::Author => given(filter.author.as_deref()).is_some(),
            PullRequestAskPart::ReviewRequested => {
                given(filter.review_requested.as_deref()).is_some()
            }
            PullRequestAskPart::Labels => !given_labels(filter).is_empty(),
            PullRequestAskPart::Text => given(filter.text.as_deref()).is_some(),
            PullRequestAskPart::Checks => filter.checks.is_some(),
            PullRequestAskPart::Order => false,
        })
        .collect()
}

impl ForgejoTracker {
    /// The API filters by open or closed only, and orders by time. (Newer servers take a
    /// `poster`, but an older one ignores it without a word, so it is not relied on.)
    pub(super) async fn fetch_page(
        &self,
        ask: &PullRequestPageAsk,
        cancel: &CancellationToken,
    ) -> Result<PullRequestPage, IssueError> {
        use PullRequestAskPart::{Author, Checks, Labels, Order, ReviewRequested, State, Text};
        let repository = ask.one_repository(ForgeKind::Forgejo)?;
        let at = PageAt::of(ask, TEA_PAGE)?;
        let mut unapplied = asked(
            &ask.filter,
            &[Author, ReviewRequested, Labels, Text, Checks],
        );
        let state = match ask.filter.state {
            PullRequestStateFilter::Open => "open",
            PullRequestStateFilter::All => "all",
            PullRequestStateFilter::Merged | PullRequestStateFilter::Closed => {
                unapplied.push(State);
                "closed"
            }
        };
        if matches!(ask.sort, PullRequestSort::Number | PullRequestSort::Title) {
            unapplied.push(Order);
        }
        let mut endpoint = format!(
            "{}/pulls?state={state}&limit={}&page={}",
            self.repo_path(),
            at.size,
            at.page
        );
        endpoint.push_str(match time_order(ask) {
            (PullRequestSort::Created, PullRequestSortOrder::Ascending) => "&sort=oldest",
            // The default, which has no name.
            (PullRequestSort::Created, PullRequestSortOrder::Descending) => "",
            (_, PullRequestSortOrder::Ascending) => "&sort=leastupdate",
            (_, PullRequestSortOrder::Descending) => "&sort=recentupdate",
        });
        let login = self.login(cancel).await?;
        let read = |value| {
            serde_json::from_value(value).map_err(|err| {
                IssueError::Failed(format!("tea api printed something unexpected: {err}"))
            })
        };
        let number = ask.number().filter(|_| at.page == 1);
        let direct = async {
            let Some(number) = number else {
                return Ok(None);
            };
            let endpoint = format!("{}/pulls/{number}", self.repo_path());
            if_found(self.api(&login, "GET", &endpoint, None, cancel).await)?
                .map(read)
                .transpose()
                .map(|pull: Option<TeaPull>| pull.map(Into::into))
        };
        let (direct, (value, total)) =
            tokio::try_join!(direct, self.get_with_total(&login, &endpoint, cancel))?;
        let listed: Vec<TeaPull> = serde_json::from_value(value).map_err(|err| {
            IssueError::Failed(format!("tea api printed something unexpected: {err}"))
        })?;
        // A server may serve smaller pages than asked for, so its count decides when it has one.
        let more = match total {
            Some(total) => !listed.is_empty() && ((at.served + listed.len()) as u64) < total,
            None => listed.len() >= at.size,
        };
        Ok(Found {
            direct,
            next: more.then(|| at.after(listed.len())),
            listed: listed.into_iter().map(Into::into).collect(),
            total,
            unapplied,
        }
        .into_page(ask, repository.as_deref()))
    }
}

impl AzureTracker {
    /// `az` filters by status, creator and reviewer, and lists the newest first only. It gives no
    /// count and no time of the last change.
    pub(super) async fn fetch_page(
        &self,
        ask: &PullRequestPageAsk,
        cancel: &CancellationToken,
    ) -> Result<PullRequestPage, IssueError> {
        use PullRequestAskPart::{Checks, Labels, Order, Text};
        let repository = ask.one_repository(ForgeKind::AzureDevOps)?;
        let at = PageAt::of(ask, PULL_REQUEST_LIST_LIMIT)?;
        let filter = &ask.filter;
        let mut unapplied = asked(filter, &[Labels, Text, Checks]);
        if (ask.sort, ask.order) != (PullRequestSort::Created, PullRequestSortOrder::Descending) {
            unapplied.push(Order);
        }
        let status = match filter.state {
            PullRequestStateFilter::Open => "active",
            PullRequestStateFilter::Merged => "completed",
            PullRequestStateFilter::Closed => "abandoned",
            PullRequestStateFilter::All => "all",
        };
        let (top, skip) = (at.size.to_string(), at.served.to_string());
        let creator = given(filter.author.as_deref());
        let reviewer = given(filter.review_requested.as_deref());
        // One argument each, so a name that starts with a dash stays a name.
        let creator_arg = creator.map(|who| format!("--creator={who}"));
        let reviewer_arg = reviewer.map(|who| format!("--reviewer={who}"));
        let mut args = vec![
            "repos",
            "pr",
            "list",
            "--project",
            &self.project,
            "--repository",
            &self.repository,
            "--status",
            status,
            "--top",
            &top,
            "--skip",
            &skip,
        ];
        args.extend(creator_arg.as_deref());
        args.extend(reviewer_arg.as_deref());
        let number = ask.number().filter(|_| at.page == 1);
        let direct = async {
            match number {
                Some(number) => self.az_one(number, cancel).await,
                None => Ok(None),
            }
        };
        let (direct, out) = match tokio::try_join!(direct, self.az(&args, cancel)) {
            Ok(found) => found,
            // A person this organization does not have opened nothing here.
            Err(IssueError::Failed(why))
                if why.to_lowercase().contains("could not resolve identity") =>
            {
                (None, "[]".to_owned())
            }
            Err(err) => return Err(err),
        };
        let listed: Vec<AzPull> = parse_json("az", &out)?;
        // `az` takes a person's name or address, and a row shows only one of them, so the pull
        // request asked for by number is checked here.
        let direct = direct
            .filter(|raw| creator.is_none_or(|who| raw.created_by.iter().any(|u| u.is(who))))
            .filter(|raw| reviewer.is_none_or(|who| raw.reviewers.iter().any(|u| u.is(who))))
            .map(|raw| self.pull_from(raw));
        let without_people = PullRequestPageAsk {
            filter: PullRequestFilter {
                author: None,
                review_requested: None,
                ..filter.clone()
            },
            ..ask.clone()
        };
        Ok(Found {
            direct,
            next: (listed.len() >= at.size).then(|| at.after(listed.len())),
            listed: listed.into_iter().map(|raw| self.pull_from(raw)).collect(),
            total: None,
            unapplied,
        }
        .into_page(&without_people, repository.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use ot_store::domain::PullRequestChecksState;

    use super::super::cli::stub::Bin;
    use super::*;
    use crate::PullRequestSource as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const GLAB_LIST: &str = include_str!("pull_fixtures/gitlab_list.json");
    const TEA_LIST: &str = include_str!("pull_fixtures/forgejo_list.json");
    const AZ_LIST: &str = include_str!("pull_fixtures/azure_list.json");

    fn heredoc(text: &str) -> String {
        format!("cat <<'JSON'\n{text}\nJSON\n")
    }

    fn numbers(page: &PullRequestPage) -> Vec<u64> {
        page.rows.iter().map(|r| r.pull_request.number).collect()
    }

    fn text(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// `ask` for the page after `page`.
    fn after(ask: &PullRequestPageAsk, page: &PullRequestPage) -> PullRequestPageAsk {
        PullRequestPageAsk {
            position: page.next.clone(),
            ..ask.clone()
        }
    }

    fn glab(bin: &Bin, script: &str) -> std::io::Result<GlabTracker> {
        let mut tracker =
            GlabTracker::new(bin.path().to_path_buf(), None).with_project("gitlab-org/cli");
        tracker.glab = bin.stub("glab", script)?.into_os_string();
        Ok(tracker)
    }

    #[tokio::test]
    async fn gitlab_pages_and_filters_merge_requests() -> TestResult {
        let bin = Bin::new()?;
        let page_of = |next: &str| {
            heredoc(&format!(
                "HTTP/2.0 200 OK\nX-Next-Page: {next}\nX-Total: 4\n\n{GLAB_LIST}"
            ))
        };
        let tracker = glab(
            &bin,
            &format!(
                "case \"$5\" in *'&page=1&'*) {};; *) {};; esac",
                page_of("2"),
                page_of("")
            ),
        )?;
        let cancel = CancellationToken::new();
        let ask = PullRequestPageAsk {
            filter: PullRequestFilter {
                state: PullRequestStateFilter::Merged,
                author: text("jay&state=all"),
                review_requested: text("kai"),
                labels: vec!["a b".to_owned(), "bug".to_owned()],
                text: text("switch arm"),
                ..PullRequestFilter::default()
            },
            sort: PullRequestSort::Title,
            order: PullRequestSortOrder::Ascending,
            page_size: 2,
            repositories: vec!["gitlab-org/cli".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let first = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!(numbers(&first), [4817, 4812]);
        assert_eq!(first.rows[0].repository.as_deref(), Some("gitlab-org/cli"));
        assert_eq!((first.total, first.unapplied.len()), (Some(4), 0));
        let second = tracker
            .pull_request_page(&after(&ask, &first), &cancel)
            .await?;
        assert_eq!(second.next, None);
        let endpoint = |page: usize| {
            format!(
                "projects/gitlab-org%2Fcli/merge_requests?state=merged&page={page}&per_page=2\
                 &order_by=title&sort=asc&author_username=jay%26state%3Dall&reviewer_username=kai\
                 &labels=a%20b,bug&in=title&search=switch%20arm"
            )
        };
        let calls = bin.calls("glab");
        assert_eq!((&calls[0][4], &calls[1][4]), (&endpoint(1), &endpoint(2)));
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_says_what_it_cannot_apply_and_finds_a_number() -> TestResult {
        let bin = Bin::new()?;
        // No headers, as from a `glab` that prints none: a full page may have another.
        let one = GLAB_LIST
            .trim()
            .trim_start_matches('[')
            .split("},\n")
            .next()
            .ok_or("a row")?;
        let tracker = glab(
            &bin,
            &format!(
                "case \"$4\" in */merge_requests/4817) {};; *) {};; esac",
                heredoc(&format!("{one}}}")),
                heredoc(GLAB_LIST)
            ),
        )?;
        let cancel = CancellationToken::new();
        let ask = PullRequestPageAsk {
            filter: PullRequestFilter {
                text: text("#4817"),
                labels: vec!["None".to_owned()],
                checks: Some(PullRequestChecksState::Failing),
                ..PullRequestFilter::default()
            },
            sort: PullRequestSort::Number,
            page_size: 2,
            ..PullRequestPageAsk::default()
        };
        let page = tracker.pull_request_page(&ask, &cancel).await?;
        // The number's own comes first, and once.
        assert_eq!(numbers(&page), [4817, 4812]);
        assert_eq!(
            page.unapplied,
            [
                PullRequestAskPart::Labels,
                PullRequestAskPart::Checks,
                PullRequestAskPart::Order
            ]
        );
        assert_eq!(page.total, None);
        assert_eq!(page.next.as_deref(), Some("2:2:2"));
        // Only what GitLab left is for the caller to apply.
        assert_eq!(
            page.leftover(&ask.filter),
            PullRequestFilter {
                state: PullRequestStateFilter::All,
                text: None,
                ..ask.filter.clone()
            }
        );
        let next = tracker
            .pull_request_page(&after(&ask, &page), &cancel)
            .await?;
        assert_eq!(numbers(&next), [4812]);
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_pages_by_state_and_leaves_the_rest() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1\" in\nlogin) echo '[{{\"name\":\"main\",\"url\":\"https://codeberg.org\"}}]';;\n\
             *) printf 'HTTP/1.1 200 OK\\nX-Total-Count: 3\\n\\n' >&2\n{};;\nesac",
            heredoc(TEA_LIST)
        );
        let mut tracker = ForgejoTracker::for_remote(
            bin.path().to_path_buf(),
            "https://codeberg.org/forgejo/forgejo",
        )
        .ok_or("a remote")?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", &script)?.into_os_string();
        let cancel = CancellationToken::new();
        let ask = PullRequestPageAsk {
            page_size: 2,
            ..PullRequestPageAsk::default()
        };
        let first = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!((first.total, first.unapplied.len()), (Some(3), 0));
        let second = tracker
            .pull_request_page(&after(&ask, &first), &cancel)
            .await?;
        // Two and two are at least the three it counts.
        assert_eq!(second.next, None);

        let narrow = PullRequestPageAsk {
            filter: PullRequestFilter {
                state: PullRequestStateFilter::Merged,
                author: text("mfenniak"),
                ..PullRequestFilter::default()
            },
            sort: PullRequestSort::Created,
            order: PullRequestSortOrder::Ascending,
            ..PullRequestPageAsk::default()
        };
        let page = tracker.pull_request_page(&narrow, &cancel).await?;
        assert_eq!(
            page.unapplied,
            [PullRequestAskPart::Author, PullRequestAskPart::State]
        );
        assert_eq!(page.total, None);
        let endpoints: Vec<String> = bin
            .calls("tea")
            .into_iter()
            .filter(|call| call[0] == "api")
            .filter_map(|call| call.last().cloned())
            .collect();
        assert_eq!(
            endpoints,
            [
                "/repos/forgejo/forgejo/pulls?state=open&limit=2&page=1&sort=recentupdate",
                "/repos/forgejo/forgejo/pulls?state=open&limit=2&page=2&sort=recentupdate",
                "/repos/forgejo/forgejo/pulls?state=closed&limit=50&page=1&sort=oldest",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn azure_pages_with_top_and_skip() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", &heredoc(AZ_LIST))?.into_os_string();
        let cancel = CancellationToken::new();
        let ask = PullRequestPageAsk {
            filter: PullRequestFilter {
                state: PullRequestStateFilter::Closed,
                author: text("--detect"),
                review_requested: text("bob@example.com"),
                text: text("fix"),
                ..PullRequestFilter::default()
            },
            sort: PullRequestSort::Created,
            page_size: 3,
            ..PullRequestPageAsk::default()
        };
        let first = tracker.pull_request_page(&ask, &cancel).await?;
        assert_eq!(first.unapplied, [PullRequestAskPart::Text]);
        tracker
            .pull_request_page(&after(&ask, &first), &cancel)
            .await?;
        let calls = bin.calls("az");
        for (call, skip) in calls.iter().zip(["0", "3"]) {
            for pair in [
                ["--status", "abandoned"],
                ["--top", "3"],
                ["--skip", skip],
                ["--creator=--detect", "--reviewer=bob@example.com"],
            ] {
                assert!(call.windows(2).any(|w| w == pair), "{pair:?} in {call:?}");
            }
        }

        // Someone the organization does not have opened nothing.
        tracker.az = bin
            .stub(
                "az",
                "echo 'ERROR: Could not resolve identity: nobody' >&2; exit 1",
            )?
            .into_os_string();
        assert!(
            tracker
                .pull_request_page(&ask, &cancel)
                .await?
                .rows
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_bad_position_or_a_second_repository_is_refused() -> TestResult {
        let bin = Bin::new()?;
        let tracker = glab(&bin, "exit 1")?;
        let cancel = CancellationToken::new();
        for position in ["", "2", "1:50:0", "2:0:50", "2:500:50", "x:50:50"] {
            let ask = PullRequestPageAsk {
                position: text(position),
                ..PullRequestPageAsk::default()
            };
            let page = tracker.pull_request_page(&ask, &cancel).await;
            assert!(matches!(page, Err(IssueError::Invalid(_))), "{page:?}");
        }
        let two = PullRequestPageAsk {
            repositories: vec!["a/b".to_owned(), "a/c".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let page = tracker.pull_request_page(&two, &cancel).await;
        assert!(matches!(page, Err(IssueError::Invalid(_))), "{page:?}");
        assert!(bin.calls("glab").is_empty());
        Ok(())
    }
}
