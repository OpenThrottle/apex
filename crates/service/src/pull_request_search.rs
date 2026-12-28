//! `pullRequests.search` (plan 01a2b0b6): one ordered page of pull requests out of every
//! repository's forge. GitHub answers for all the repositories of a host in one search and any
//! other forge for one at a time; each such *source* is paged on its own and the pages are merged,
//! so a row is given out only once no source with more pages could still hold an earlier one.
//! Where each source stands travels in the cursor, so otd keeps no session.
//!
//! The pages themselves are kept for 30 seconds, asked for at most [`MAX_ASKS`] at a time, and
//! asked for once more when a forge did not answer.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{
    ForgeKind, PULL_REQUEST_LIST_LIMIT, PullRequestFailureKind, PullRequestFilter,
    PullRequestQuery, PullRequestSearch, PullRequestSearchFailure, PullRequestSort,
    PullRequestSortOrder, Repository, RepositoryId, RepositoryPullRequest, UnixMillis,
    apply_pull_request_filter, compare_pull_requests,
};
use ot_issues::{
    IssueError, PULL_REQUEST_PAGE_SIZE, PullRequestAskPart, PullRequestForge, PullRequestPage,
    PullRequestPageAsk, PullRequestPageRow,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::pull_requests::{KEPT, TTL_MS};
use crate::rpc::store_error;

/// How many requests to forges run at the same time.
const MAX_ASKS: u32 = 4;
/// How long a forge has to answer one page. A CLI that hangs must not hold its place for ever.
const ASK_TIMEOUT: Duration = Duration::from_secs(45);
/// How long to wait before asking again after a forge did not answer.
const RETRY_PAUSE: Duration = Duration::from_millis(500);
/// How many pages of one source a search reads before it answers with what it has: a filter the
/// forge cannot apply may leave nothing of many pages.
const MAX_READS: usize = 5;
/// The most pages of one repository's open pull requests that are read.
const MAX_OPEN_PAGES: usize = 100;

/// Why a forge's pull requests could not be read, as people are told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trouble {
    pub(crate) kind: PullRequestFailureKind,
    pub(crate) reason: String,
    pub(crate) detail: Option<String>,
}

/// What `text`, a forge's failure, says of a forge that did not answer.
fn no_answer(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    let status = |code: &str| {
        ["http ", "status ", "code: ", "error ", "error: ", "("]
            .iter()
            .any(|before| text.contains(&format!("{before}{code}")))
    };
    if status("502") || text.contains("bad gateway") {
        Some("502")
    } else if status("503") || text.contains("service unavailable") {
        Some("503")
    } else if status("504") || text.contains("gateway time") {
        Some("504")
    } else if [
        "timed out",
        "timeout",
        "deadline exceeded",
        "request in time",
    ]
    .iter()
    .any(|sign| text.contains(sign))
    {
        Some("timed out")
    } else {
        None
    }
}

/// Whether asking again could help: only when the forge itself did not answer.
fn worth_a_retry(answer: &Result<PullRequestPage, IssueError>) -> bool {
    match answer {
        Ok(page) => page
            .failures
            .iter()
            .any(|failure| no_answer(&failure.reason).is_some()),
        Err(IssueError::Failed(why)) => no_answer(why).is_some(),
        Err(_) => false,
    }
}

impl Trouble {
    fn plain(kind: PullRequestFailureKind, reason: String) -> Self {
        Self {
            kind,
            reason,
            detail: None,
        }
    }

    /// `forge`'s failure `err`, in words for people and with its own kept as the detail.
    pub(crate) fn of(forge: &str, err: &IssueError) -> Self {
        use PullRequestFailureKind::{NotFound, Other, SignedOut, Temporary};
        let put = |kind, reason: String, raw: &str| Self {
            kind,
            reason,
            detail: Some(raw.to_owned()),
        };
        match err {
            IssueError::Unavailable(why) if why.contains("not signed in") => {
                Self::plain(SignedOut, why.clone())
            }
            IssueError::NotFound(raw) => put(
                NotFound,
                format!("{forge} does not have this repository, or this account cannot see it"),
                raw,
            ),
            IssueError::Failed(raw) => {
                let lower = raw.to_lowercase();
                if let Some(what) = no_answer(raw) {
                    put(Temporary, format!("{forge} did not answer ({what})"), raw)
                } else if ["error connecting", "no such host", "could not resolve host"]
                    .iter()
                    .any(|sign| lower.contains(sign))
                {
                    put(Temporary, format!("{forge} could not be reached"), raw)
                } else {
                    put(
                        Other,
                        format!("{forge} could not list the pull requests"),
                        raw,
                    )
                }
            }
            other => Self::plain(Other, other.to_string()),
        }
    }

    /// Why one repository was left out of a page that holds the others.
    fn of_repository(forge: &str, why: &str) -> Self {
        // The adapter's own sentence for a repository the forge does not show.
        if why.contains("has no repository") {
            return Self::plain(PullRequestFailureKind::NotFound, why.to_owned());
        }
        Self::of(forge, &IssueError::Failed(why.to_owned()))
    }

    fn about(self, repository_id: RepositoryId) -> PullRequestSearchFailure {
        PullRequestSearchFailure {
            repository_id,
            reason: self.reason,
            kind: self.kind,
            detail: self.detail,
        }
    }
}

/// A page and when it was read.
#[derive(Debug)]
struct KeptPage {
    at: UnixMillis,
    repositories: Vec<RepositoryId>,
    page: Arc<PullRequestPage>,
}

/// The pages kept, by listing (source, filter, order and size) and position.
#[derive(Debug, Default)]
struct Pages {
    kept: HashMap<(String, Option<String>), KeptPage>,
    /// Counts the writes, so a page asked for before one is not kept after it.
    writes: u64,
}

/// What asking forges for pages shares across searches.
#[derive(Debug)]
pub(crate) struct PullRequestPages {
    pages: Mutex<Pages>,
    asks: Semaphore,
    /// Repositories whose failure to be read for the threads' links has been logged.
    warned: Mutex<HashSet<RepositoryId>>,
}

impl Default for PullRequestPages {
    fn default() -> Self {
        Self {
            pages: Mutex::default(),
            asks: Semaphore::new(MAX_ASKS as usize),
            warned: Mutex::default(),
        }
    }
}

impl PullRequestPages {
    fn pages(&self) -> MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fresh(
        &self,
        key: &(String, Option<String>),
        now: UnixMillis,
    ) -> Option<Arc<PullRequestPage>> {
        let pages = self.pages();
        let kept = pages.kept.get(key)?;
        (now.0.saturating_sub(kept.at.0) < TTL_MS).then(|| Arc::clone(&kept.page))
    }

    fn keep(&self, key: (String, Option<String>), page: KeptPage, writes: u64) {
        let mut pages = self.pages();
        if pages.writes != writes {
            return;
        }
        let now = page.at.0;
        pages
            .kept
            .retain(|_, kept| now.saturating_sub(kept.at.0) < TTL_MS);
        if pages.kept.len() >= KEPT {
            pages.kept.clear();
        }
        pages.kept.insert(key, page);
    }

    /// Forget every page of `listing`: a refresh starts it over.
    fn drop_listing(&self, listing: &str) {
        self.pages().kept.retain(|(kept, _), _| kept != listing);
    }

    /// Forget every page `repository` is in, the ones it shares with others too.
    pub(crate) fn drop_repository(&self, repository: RepositoryId) {
        let mut pages = self.pages();
        pages.writes += 1;
        pages
            .kept
            .retain(|_, page| !page.repositories.contains(&repository));
    }

    /// Note whether `repository` could be read; true the first time it could not since it last
    /// could.
    pub(crate) fn newly_failing(&self, repository: RepositoryId, failing: bool) -> bool {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if failing {
            warned.insert(repository)
        } else {
            warned.remove(&repository);
            false
        }
    }
}

/// Repositories a forge is asked for together.
#[derive(Debug)]
struct Source {
    forge: Option<ForgeKind>,
    /// Each with its path on the forge, when its remote names one.
    repositories: Vec<(RepositoryId, Option<String>)>,
}

impl Source {
    fn name(&self) -> &'static str {
        self.forge.map_or("The forge", ForgeKind::display_name)
    }

    fn asked(&self) -> Vec<String> {
        self.repositories
            .iter()
            .filter_map(|(_, path)| path.clone())
            .collect()
    }

    fn ids(&self) -> Vec<RepositoryId> {
        self.repositories.iter().map(|(id, _)| *id).collect()
    }

    /// The repository a page calls `name`.
    fn id_of(&self, name: Option<&str>) -> Option<RepositoryId> {
        if let [(only, _)] = self.repositories.as_slice() {
            return Some(*only);
        }
        let name = name?;
        self.repositories
            .iter()
            .find(|(_, path)| {
                path.as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(name))
            })
            .map(|(id, _)| *id)
    }

    fn key_of(&self, row: &PullRequestPageRow) -> Option<(RepositoryId, u64)> {
        let id = self.id_of(row.repository.as_deref())?;
        Some((id, row.pull_request.number))
    }

    /// How many requests `ask` makes at once: a typed number is looked up beside the listing,
    /// except by GitHub, which answers both in one.
    fn weight(&self, ask: &PullRequestPageAsk) -> u32 {
        let number = typed_number(&ask.filter).is_some() && ask.position.is_none();
        if number && self.forge != Some(ForgeKind::GitHub) {
            2
        } else {
            1
        }
    }
}

fn typed_number(filter: &PullRequestFilter) -> Option<u64> {
    match PullRequestQuery::parse(filter.text.as_deref().unwrap_or_default()) {
        PullRequestQuery::Number(number) => Some(number),
        _ => None,
    }
}

/// An order of rows: the pull request a typed number names first, then by the sort.
#[derive(Clone, Copy, Debug)]
struct RowOrder {
    sort: PullRequestSort,
    order: PullRequestSortOrder,
    number: Option<u64>,
}

impl RowOrder {
    fn compare(&self, a: &RepositoryPullRequest, b: &RepositoryPullRequest) -> Ordering {
        let later = |pull: &RepositoryPullRequest| Some(pull.number) != self.number;
        later(a)
            .cmp(&later(b))
            .then_with(|| compare_pull_requests(a, b, self.sort, self.order))
    }
}

/// What the forges are asked to order by, so that their pages can be merged. Only GitLab orders by
/// title and none by number, so the others are asked for the newest activity, or as they were
/// opened, and only the loaded rows are put in the order asked for.
fn merge_order(
    sort: PullRequestSort,
    order: PullRequestSortOrder,
    sources: &[Source],
) -> (PullRequestSort, PullRequestSortOrder) {
    match sort {
        PullRequestSort::Updated | PullRequestSort::Created => (sort, order),
        PullRequestSort::Number => (PullRequestSort::Created, order),
        PullRequestSort::Title
            if sources
                .iter()
                .all(|source| source.forge == Some(ForgeKind::GitLab)) =>
        {
            (sort, order)
        }
        PullRequestSort::Title => (PullRequestSort::Updated, PullRequestSortOrder::Descending),
    }
}

/// A time as every forge's is compared: in UTC, to the second. Some write an offset or fractions,
/// and times are ordered as text.
fn in_utc(time: Option<String>) -> Option<String> {
    let time = time?;
    let second = time
        .parse::<jiff::Timestamp>()
        .and_then(|at| jiff::Timestamp::from_second(at.as_second()));
    Some(second.map_or(time, |at| at.to_string()))
}

/// The last row given out of a page: what the order goes by, so the rest of the page is found
/// again even when the page has changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    #[serde(rename = "r")]
    repository: Option<RepositoryId>,
    #[serde(rename = "n")]
    number: u64,
    #[serde(rename = "u", default, skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

impl Mark {
    fn of(pull: &RepositoryPullRequest, sort: PullRequestSort) -> Self {
        let created = || pull.created_at.clone();
        Self {
            repository: pull.repository_id,
            number: pull.number,
            updated: (sort == PullRequestSort::Updated)
                .then(|| pull.updated_at.clone().or_else(created))
                .flatten(),
            created: (sort == PullRequestSort::Created).then(created).flatten(),
            title: (sort == PullRequestSort::Title).then(|| pull.title.clone()),
        }
    }

    fn row(&self) -> RepositoryPullRequest {
        RepositoryPullRequest {
            repository_id: self.repository,
            number: self.number,
            updated_at: self.updated.clone(),
            created_at: self.created.clone(),
            title: self.title.clone().unwrap_or_default(),
            ..RepositoryPullRequest::default()
        }
    }
}

/// Where a source is: the page it is on, and what of it was given out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    /// The source's index among the search's.
    #[serde(rename = "i")]
    source: usize,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    position: Option<String>,
    #[serde(rename = "m", default, skip_serializing_if = "Option::is_none")]
    mark: Option<Mark>,
    /// The last row of the page before. A pull request that came on top since pushes it on to this
    /// page, and then every row up to it was given out already.
    #[serde(rename = "l", default, skip_serializing_if = "Option::is_none")]
    last: Option<(RepositoryId, u64)>,
}

/// Where a search goes on from.
#[derive(Debug, Serialize, Deserialize)]
struct Cursor {
    /// The search it belongs to ([`search_id`]).
    #[serde(rename = "q")]
    search: u64,
    /// The size of the pages the forges are asked for, whatever a later `limit` is.
    #[serde(rename = "z")]
    size: usize,
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    total: Option<u64>,
    #[serde(rename = "s")]
    places: Vec<Place>,
}

fn not_a_cursor() -> ApiError {
    ApiError::Invalid("This cursor is not a place in this list: load it again".to_owned())
}

impl Cursor {
    fn write(&self) -> RpcResult<String> {
        let json = serde_json::to_vec(self).map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(URL_SAFE_NO_PAD.encode(json))
    }

    /// The cursor `text`, when it belongs to `search` over `sources` sources.
    fn read(text: &str, search: u64, sources: usize) -> Result<Self, ApiError> {
        let cursor: Self = URL_SAFE_NO_PAD
            .decode(text.trim())
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .ok_or_else(not_a_cursor)?;
        let mut seen = HashSet::new();
        let fits = cursor.search == search
            && (1..=PULL_REQUEST_LIST_LIMIT).contains(&cursor.size)
            && !cursor.places.is_empty()
            && cursor
                .places
                .iter()
                .all(|place| place.source < sources && seen.insert(place.source));
        if fits {
            Ok(cursor)
        } else {
            Err(not_a_cursor())
        }
    }
}

/// What tells one search from another: its filter, its order and what it asks.
fn search_id(
    filter: &PullRequestFilter,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
    sources: &[Source],
) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    format!("{filter:?}|{sort:?}|{order:?}|{sources:?}").hash(&mut hasher);
    hasher.finish()
}

/// A source while its pages are merged with the others'.
#[derive(Debug)]
struct Lane<'a> {
    source: &'a Source,
    place: Place,
    /// What is left of the page at `place`, in order.
    rows: VecDeque<RepositoryPullRequest>,
    /// The page at `place` has been read.
    loaded: bool,
    /// The page after it.
    next: Option<String>,
    /// The last row of the page at `place`, as the forge lists it.
    last: Option<(RepositoryId, u64)>,
    reads: usize,
    /// It could not be read; true when asking again later may work.
    failed: Option<bool>,
    total: Option<u64>,
}

impl<'a> Lane<'a> {
    fn new(source: &'a Source, place: Place) -> Self {
        Self {
            source,
            place,
            rows: VecDeque::new(),
            loaded: false,
            next: None,
            last: None,
            reads: 0,
            failed: None,
            total: None,
        }
    }

    /// Whether its next row, if it has one, is on a page not read yet.
    fn hungry(&self) -> bool {
        self.failed.is_none() && self.rows.is_empty() && (!self.loaded || self.next.is_some())
    }

    /// Move to the page to read next.
    fn advance(&mut self) {
        if self.loaded {
            self.place.position = self.next.take();
            self.place.mark = None;
            self.place.last = self.last.take().or(self.place.last);
            self.loaded = false;
        }
    }

    /// Where a later search goes on with this source; none when it is done with. A source that
    /// did not answer keeps its place once some of it was given out, so its rest is not lost.
    fn rest(mut self, going_on: bool) -> Option<Place> {
        match self.failed {
            Some(temporary) => {
                (temporary && (going_on || self.place.position.is_some())).then_some(self.place)
            }
            None if !self.rows.is_empty() => Some(self.place),
            None if self.next.is_some() => {
                self.advance();
                Some(self.place)
            }
            None => None,
        }
    }
}

impl Service {
    /// The repositories as the forges are asked for them, and those that cannot be asked for.
    async fn pull_request_sources(
        &self,
        repositories: &[Repository],
    ) -> (Vec<Source>, Vec<PullRequestSearchFailure>) {
        let mut shared: BTreeMap<(&str, String), Source> = BTreeMap::new();
        let mut alone = Vec::new();
        let mut failures = Vec::new();
        for repository in repositories {
            match self.issues.pull_request_scope(repository).await {
                Ok(Some(scope)) if scope.searches_many() => shared
                    .entry((scope.forge.display_name(), scope.host))
                    .or_insert_with(|| Source {
                        forge: Some(scope.forge),
                        repositories: Vec::new(),
                    })
                    .repositories
                    .push((repository.id, Some(scope.repository))),
                Ok(scope) => alone.push(Source {
                    forge: scope.as_ref().map(|scope| scope.forge),
                    repositories: vec![(repository.id, scope.map(|scope| scope.repository))],
                }),
                Err(err) => failures.push(Trouble::of("The forge", &err).about(repository.id)),
            }
        }
        let mut sources: Vec<Source> = shared.into_values().chain(alone).collect();
        // A cursor names a source by its place, so the order is the same every time.
        for source in &mut sources {
            source.repositories.sort_by_key(|(id, _)| *id);
        }
        sources.sort_by_key(|source| source.repositories.first().map(|(id, _)| *id));
        (sources, failures)
    }

    /// The adapter that reads `source`.
    async fn source_forge(&self, source: &Source) -> Result<Arc<dyn PullRequestForge>, IssueError> {
        let Some((first, _)) = source.repositories.first() else {
            return Err(IssueError::Invalid("no repository to ask for".to_owned()));
        };
        match self.pull_request_forge_raw(*first).await {
            Ok(forge) => forge,
            Err(err) => {
                let why = err.message();
                let why = why.strip_prefix("invalid input: ").unwrap_or(why);
                Err(IssueError::Unavailable(why.to_owned()))
            }
        }
    }

    /// One page of `source`: the kept one unless `refresh`, else the forge's, asked for once more
    /// when it did not answer. A page with a failure in it is never kept.
    async fn read_page(
        &self,
        source: &Source,
        ask: &PullRequestPageAsk,
        refresh: bool,
    ) -> Result<Arc<PullRequestPage>, IssueError> {
        let shared = &self.pull_requests.pages;
        let listing = {
            let first = PullRequestPageAsk {
                position: None,
                ..ask.clone()
            };
            format!("{source:?}|{first:?}")
        };
        if refresh && ask.position.is_none() {
            shared.drop_listing(&listing);
        }
        let key = (listing, ask.position.clone());
        if !refresh && let Some(kept) = shared.fresh(&key, self.now()) {
            return Ok(kept);
        }
        let writes = shared.pages().writes;
        let forge = self.source_forge(source).await?;
        let ask_once = || async {
            let _turn = shared
                .asks
                .acquire_many(source.weight(ask))
                .await
                .map_err(|_| IssueError::Cancelled)?;
            let cancel = CancellationToken::new();
            tokio::time::timeout(ASK_TIMEOUT, forge.pull_request_page(ask, &cancel))
                .await
                .unwrap_or_else(|_| {
                    Err(IssueError::Failed(format!(
                        "timed out: no answer within {} seconds",
                        ASK_TIMEOUT.as_secs()
                    )))
                })
        };
        let mut answer = ask_once().await;
        if worth_a_retry(&answer) {
            tokio::time::sleep(RETRY_PAUSE).await;
            let again = ask_once().await;
            // Some of the repositories are better than none.
            if again.is_ok() || answer.is_err() {
                answer = again;
            }
        }
        let page = Arc::new(answer?);
        if page.failures.is_empty() {
            let kept = KeptPage {
                at: self.now(),
                repositories: source.ids(),
                page: Arc::clone(&page),
            };
            shared.keep(key, kept, writes);
        }
        Ok(page)
    }

    /// One page of the pull requests `filter` keeps across the repositories, in order.
    pub(crate) async fn pull_requests_search(
        &self,
        filter: Option<PullRequestFilter>,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
        limit: Option<u32>,
        cursor: Option<String>,
        refresh: bool,
    ) -> RpcResult<PullRequestSearch> {
        let mut filter = filter.unwrap_or_default();
        let (sort, order) = (sort.unwrap_or_default(), order.unwrap_or_default());
        let limit = limit
            .and_then(|limit| usize::try_from(limit).ok())
            .unwrap_or(PULL_REQUEST_PAGE_SIZE)
            .clamp(1, PULL_REQUEST_LIST_LIMIT);
        let wanted = std::mem::take(&mut filter.repository_ids);
        let repositories: Vec<Repository> = self
            .store
            .list_repositories(false)
            .await
            .map_err(store_error)?
            .into_iter()
            // A repository with no remote has no forge to ask.
            .filter(|repository| repository.remote_url.is_some())
            .filter(|repository| wanted.is_empty() || wanted.contains(&repository.id))
            .collect();
        let (sources, mut failures) = self.pull_request_sources(&repositories).await;
        let search = search_id(&filter, sort, order, &sources);
        let cursor = cursor
            .map(|text| Cursor::read(&text, search, sources.len()))
            .transpose()?;
        let (merge_sort, merge_by) = merge_order(sort, order, &sources);
        let number = typed_number(&filter);
        let merged = RowOrder {
            sort: merge_sort,
            order: merge_by,
            number,
        };
        let going_on = cursor.is_some();
        let (size, places) = match &cursor {
            Some(cursor) => (cursor.size, cursor.places.clone()),
            None => (
                limit,
                (0..sources.len())
                    .map(|source| Place {
                        source,
                        position: None,
                        mark: None,
                        last: None,
                    })
                    .collect(),
            ),
        };
        let mut lanes: Vec<Lane> = places
            .into_iter()
            .filter_map(|place| Some(Lane::new(sources.get(place.source)?, place)))
            .collect();
        let mut partial = merge_sort != sort;
        let mut capped = false;
        let mut rows: Vec<RepositoryPullRequest> = Vec::new();
        let mut given = HashSet::new();
        while rows.len() < limit {
            let mut hungry: Vec<&mut Lane> =
                lanes.iter_mut().filter(|lane| lane.hungry()).collect();
            if hungry.iter().any(|lane| lane.reads >= MAX_READS) {
                break;
            }
            if hungry.is_empty() {
                let Some(first) = lanes
                    .iter_mut()
                    .filter(|lane| !lane.rows.is_empty())
                    .min_by(|a, b| merged.compare(&a.rows[0], &b.rows[0]))
                else {
                    break;
                };
                if let Some(row) = first.rows.pop_front() {
                    first.place.mark = Some(Mark::of(&row, merge_sort));
                    // A page read a moment after the one before may repeat a row that moved.
                    if given.insert((row.repository_id, row.number)) {
                        rows.push(row);
                    }
                }
                continue;
            }
            let answers = futures_util::future::join_all(hungry.iter_mut().map(|lane| {
                lane.advance();
                lane.reads += 1;
                let (source, position) = (lane.source, lane.place.position.clone());
                let ask = PullRequestPageAsk {
                    filter: filter.clone(),
                    sort: merge_sort,
                    order: merge_by,
                    page_size: size,
                    position,
                    repositories: source.asked(),
                };
                async move { self.read_page(source, &ask, refresh).await }
            }))
            .await;
            for (lane, answer) in hungry.into_iter().zip(answers) {
                let name = lane.source.name();
                let page = match answer {
                    Ok(page) => page,
                    // The adapter does not know the place: the cursor was made up or is too old.
                    Err(IssueError::Invalid(_)) if lane.place.position.is_some() => {
                        return Err(not_a_cursor().into());
                    }
                    Err(err) => {
                        let trouble = Trouble::of(name, &err);
                        lane.failed = Some(trouble.kind == PullRequestFailureKind::Temporary);
                        for id in lane.source.ids() {
                            add_failure(&mut failures, trouble.clone().about(id));
                        }
                        continue;
                    }
                };
                for failure in &page.failures {
                    if let Some(id) = lane.source.id_of(Some(&failure.repository)) {
                        let trouble = Trouble::of_repository(name, &failure.reason);
                        add_failure(&mut failures, trouble.about(id));
                    }
                }
                // Azure DevOps gives no time of the last change, so its newest first is in order
                // by what its rows do say.
                partial |= page.unapplied.contains(&PullRequestAskPart::Order)
                    && (merge_sort, merge_by)
                        != (PullRequestSort::Updated, PullRequestSortOrder::Descending);
                capped |= page.capped;
                lane.total = page.total;
                lane.next.clone_from(&page.next);
                lane.loaded = true;
                let last = page.rows.last();
                lane.last = last.and_then(|row| lane.source.key_of(row));
                lane.rows = lane_rows(lane, &page, &filter, merged);
            }
        }
        // A second page of the answer keeps the first one's count.
        let total = match &cursor {
            Some(cursor) => cursor.total,
            None => lanes
                .iter()
                .filter(|lane| lane.failed.is_none())
                .map(|lane| lane.total)
                .reduce(|sum, more| Some(sum? + more?))
                .flatten(),
        };
        let all_failed = !lanes.is_empty() && lanes.iter().all(|lane| lane.failed.is_some());
        let places: Vec<Place> = lanes
            .into_iter()
            .filter_map(|lane| lane.rest(going_on))
            .collect();
        let whole = !going_on && places.is_empty();
        let total = if whole && !capped && !all_failed {
            u64::try_from(rows.len()).ok()
        } else {
            total
        };
        let wanted = RowOrder {
            sort,
            order,
            number,
        };
        rows.sort_by(|a, b| wanted.compare(a, b));
        Ok(PullRequestSearch {
            pull_requests: rows,
            failures,
            next: if places.is_empty() {
                None
            } else {
                Some(
                    Cursor {
                        search,
                        size,
                        total,
                        places,
                    }
                    .write()?,
                )
            },
            total,
            partial_sort: partial && !whole,
            capped,
        })
    }

    /// The open pull requests of `repository`, newest first, page after page until there are no
    /// more or `enough` of them were read.
    pub(crate) async fn open_pull_requests(
        &self,
        repository: &Repository,
        enough: impl Fn(&[RepositoryPullRequest]) -> bool,
    ) -> Result<Vec<RepositoryPullRequest>, Trouble> {
        let scope = self
            .issues
            .pull_request_scope(repository)
            .await
            .map_err(|err| Trouble::of("The forge", &err))?;
        let source = Source {
            forge: scope.as_ref().map(|scope| scope.forge),
            repositories: vec![(repository.id, scope.map(|scope| scope.repository))],
        };
        let mut ask = PullRequestPageAsk {
            sort: PullRequestSort::Created,
            page_size: PULL_REQUEST_LIST_LIMIT,
            repositories: source.asked(),
            ..PullRequestPageAsk::default()
        };
        let mut found: Vec<RepositoryPullRequest> = Vec::new();
        let mut seen = HashSet::new();
        for _ in 0..MAX_OPEN_PAGES {
            let page = self
                .read_page(&source, &ask, false)
                .await
                .map_err(|err| Trouble::of(source.name(), &err))?;
            if let Some(failure) = page.failures.first() {
                return Err(Trouble::of_repository(source.name(), &failure.reason));
            }
            found.extend(
                page.rows
                    .iter()
                    .map(|row| &row.pull_request)
                    .filter(|pull| seen.insert(pull.number))
                    .map(|pull| RepositoryPullRequest {
                        repository_id: Some(repository.id),
                        ..pull.clone()
                    }),
            );
            if page.capped {
                tracing::warn!(
                    repository = %repository.name,
                    read = found.len(),
                    "the forge serves no more of the open pull requests: the oldest are left out"
                );
            }
            if page.next.is_none() || enough(&found) {
                break;
            }
            ask.position.clone_from(&page.next);
        }
        Ok(found)
    }
}

fn add_failure(failures: &mut Vec<PullRequestSearchFailure>, failure: PullRequestSearchFailure) {
    if !failures
        .iter()
        .any(|known| known.repository_id == failure.repository_id)
    {
        failures.push(failure);
    }
}

/// The rows of `page` still to be given out, in order: narrowed by what the forge could not apply,
/// and those after the lane's mark when some of the page was given out before.
fn lane_rows(
    lane: &Lane,
    page: &PullRequestPage,
    filter: &PullRequestFilter,
    order: RowOrder,
) -> VecDeque<RepositoryPullRequest> {
    let repeated = lane.place.last.and_then(|last| {
        let is_last = |row| lane.source.key_of(row) == Some(last);
        page.rows.iter().position(is_last)
    });
    let rows = page
        .rows
        .iter()
        .skip(repeated.map_or(0, |at| at + 1))
        .filter_map(|row| {
            let pull = row.pull_request.clone();
            Some(RepositoryPullRequest {
                repository_id: Some(lane.source.id_of(row.repository.as_deref())?),
                created_at: in_utc(pull.created_at),
                updated_at: in_utc(pull.updated_at),
                ..pull
            })
        })
        .collect();
    let mut rows = apply_pull_request_filter(rows, &page.leftover(filter), order.sort, order.order);
    if let Some(mark) = lane.place.mark.as_ref().map(Mark::row) {
        rows.retain(|row| order.compare(&mark, row) == Ordering::Less);
    }
    rows.sort_by(|a, b| order.compare(a, b));
    rows.into()
}

#[cfg(test)]
mod tests {
    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::codes;
    use ot_api::domain::{
        ChatAccess, CheckoutKind, IssueTrackerKind, NewChat, NewCheckout, NewRepository,
        PullRequestChecksState, PullRequestStateFilter, PullRequestWrite,
        RepositoryPullRequestState,
    };
    use ot_issues::FakeTracker;

    use super::*;
    use crate::{Config, ManualClock};

    struct Rig {
        _dir: tempfile::TempDir,
        service: Service,
        clock: Arc<ManualClock>,
        fake: Arc<FakeTracker>,
    }

    /// What a search is asked for beyond its filter.
    #[derive(Default)]
    struct Ask {
        filter: PullRequestFilter,
        sort: PullRequestSort,
        limit: Option<u32>,
        cursor: Option<String>,
        refresh: bool,
    }

    impl Rig {
        async fn new(fake: FakeTracker) -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let clock = Arc::new(ManualClock::new(UnixMillis(1_000)));
            let config = Config {
                model_dir: dir.path().join("no-model"),
                secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
                forge: crate::ForgeChoice::Fake(None),
                run_scheduler: false,
                clock: Arc::clone(&clock) as Arc<dyn crate::Clock>,
                ..Config::default()
            };
            let fake = Arc::new(fake);
            let service = Service::open(&dir.path().join("otd.db"), config)
                .await?
                .with_fake_tracker(Arc::clone(&fake));
            Ok(Self {
                _dir: dir,
                service,
                clock,
                fake,
            })
        }

        async fn github() -> anyhow::Result<Self> {
            Self::new(FakeTracker::new(IssueTrackerKind::GitHub)).await
        }

        /// A repository at `host/path`. Each host is a source of its own.
        async fn repository(&self, host: &str, path: &str) -> anyhow::Result<RepositoryId> {
            Ok(self
                .service
                .store()
                .register_repository(NewRepository {
                    name: path.to_owned(),
                    remote_url: Some(format!("https://{host}/{path}")),
                    ..NewRepository::default()
                })
                .await?
                .id)
        }

        async fn search(&self, ask: Ask) -> anyhow::Result<PullRequestSearch> {
            Ok(self
                .service
                .pull_requests_search(
                    Some(ask.filter),
                    Some(ask.sort),
                    None,
                    ask.limit,
                    ask.cursor,
                    ask.refresh,
                )
                .await?)
        }
    }

    fn pull(number: u64, updated_at: String) -> RepositoryPullRequest {
        RepositoryPullRequest {
            number,
            title: format!("Change {number}"),
            branch: format!("change-{number}"),
            base: Some("main".to_owned()),
            url: format!("https://github.com/acme/app/pull/{number}"),
            created_at: Some(updated_at.clone()),
            updated_at: Some(updated_at),
            ..RepositoryPullRequest::default()
        }
    }

    fn at(minute: u64) -> String {
        format!("2026-12-01T{:02}:{:02}:00Z", minute / 60, minute % 60)
    }

    #[tokio::test]
    async fn three_sources_page_as_one_list_even_when_it_changes_in_between() -> anyhow::Result<()>
    {
        let rig = Rig::github().await?;
        let mut minutes = BTreeMap::new();
        for (n, (host, path, count)) in [
            ("github.com", "acme/app", 23_u64),
            ("ghe.one", "acme/lib", 17),
            ("ghe.two", "acme/docs", 40),
        ]
        .into_iter()
        .enumerate()
        {
            let id = rig.repository(host, path).await?;
            let mut pulls = Vec::new();
            for number in 1..=count {
                // Interleaved, with some of the same minute in two repositories.
                let minute = number * (n as u64 + 2);
                minutes.insert((id, number), minute);
                pulls.push(pull(
                    number,
                    if n == 1 {
                        // The same time, as a server in another time zone writes it.
                        format!(
                            "2026-12-01T{:02}:{:02}:00.250+02:00",
                            minute / 60 + 2,
                            minute % 60
                        )
                    } else {
                        at(minute)
                    },
                ));
            }
            rig.fake.set_repository_pull_requests(path, pulls);
        }
        let mut found = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let page = rig
                .search(Ask {
                    limit: Some(7),
                    cursor,
                    ..Ask::default()
                })
                .await?;
            assert_eq!(page.total, Some(80));
            assert!(page.failures.is_empty() && !page.partial_sort);
            found.extend(page.pull_requests);
            pages += 1;
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
            assert_eq!(found.len(), pages * 7);
            // The kept pages expire, so each page is read again from its place.
            rig.clock.advance(Duration::from_secs(31));
        }
        let keys: Vec<_> = found
            .iter()
            .filter_map(|p| Some((p.repository_id?, p.number)))
            .collect();
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 80);
        assert_eq!(keys.len(), 80);
        let times: Vec<_> = keys.iter().map(|key| minutes[key]).collect();
        assert!(times.is_sorted_by(|a, b| a >= b), "{times:?}");

        // A new pull request on top of a page given out in part repeats and skips nothing.
        let first = rig
            .search(Ask {
                limit: Some(7),
                refresh: true,
                ..Ask::default()
            })
            .await?;
        let mut docs: Vec<_> = (1..=40)
            .map(|number| pull(number, at(number * 4)))
            .collect();
        docs.push(pull(41, at(1000)));
        rig.fake.set_repository_pull_requests("acme/docs", docs);
        rig.clock.advance(Duration::from_secs(31));
        let second = rig
            .search(Ask {
                limit: Some(7),
                cursor: first.next,
                ..Ask::default()
            })
            .await?;
        assert_eq!(second.pull_requests, found[7..14]);
        Ok(())
    }

    #[tokio::test]
    async fn no_more_than_four_requests_run_at_once() -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        for n in 0..12 {
            rig.repository(&format!("ghe{n}.test"), "acme/app").await?;
        }
        rig.fake.delay_pull_requests(Duration::from_millis(40));
        // Two searches at once share the limit.
        let other = Ask {
            sort: PullRequestSort::Created,
            ..Ask::default()
        };
        let (one, two) = tokio::join!(rig.search(Ask::default()), rig.search(other));
        assert_eq!(one?.pull_requests.len(), 36);
        assert_eq!(two?.pull_requests.len(), 36);
        assert_eq!(rig.fake.pull_request_asks().len(), 24);
        assert_eq!(rig.fake.pull_request_pages_peak(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn a_refresh_and_a_write_ask_again_inside_the_window() -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        let app = rig.repository("github.com", "acme/app").await?;
        rig.repository("github.com", "acme/lib").await?;
        let asks = || rig.fake.pull_request_asks().len();
        assert_eq!(rig.search(Ask::default()).await?.pull_requests.len(), 6);
        rig.search(Ask::default()).await?;
        // One search for both repositories, kept.
        assert_eq!(asks(), 1);
        assert_eq!(rig.fake.pull_request_asks()[0].repositories.len(), 2);

        rig.fake.set_pull_requests(Vec::new());
        let refreshed = rig
            .search(Ask {
                refresh: true,
                ..Ask::default()
            })
            .await?;
        assert_eq!((refreshed.pull_requests.len(), asks()), (0, 2));
        // What it read replaced what was kept.
        assert!(rig.search(Ask::default()).await?.pull_requests.is_empty());
        assert_eq!(asks(), 2);

        // Failing or not, a write drops the page its repository shares.
        let write = PullRequestWrite::Comment {
            body: "hello".to_owned(),
        };
        let _ = rig.service.pull_requests_write(app, 15, write).await;
        rig.search(Ask::default()).await?;
        assert_eq!(asks(), 3);
        rig.clock.advance(Duration::from_secs(31));
        rig.search(Ask::default()).await?;
        assert_eq!(asks(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn a_502_is_asked_again_once_and_named_per_repository() -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        let app = rig.repository("github.com", "acme/app").await?;
        let down = rig.repository("github.com", "acme/down").await?;
        // One repository of the search fails: the other's rows are there.
        rig.fake.fail_pull_requests("acme/down", Some("HTTP 502"));
        let some = rig.search(Ask::default()).await?;
        assert_eq!(rig.fake.pull_request_asks().len(), 2);
        assert_eq!(some.pull_requests.len(), 3);
        assert_eq!(some.failures.len(), 1);
        assert_eq!(some.failures[0].repository_id, down);

        // The search fails as a whole: both are named.
        let raw = "gh api graphql failed: gh: HTTP 502: 502 Bad Gateway";
        rig.fake.fail_pull_request_pages(Some(raw));
        let none = rig.search(Ask::default()).await?;
        assert_eq!(rig.fake.pull_request_asks().len(), 4);
        let named: HashSet<_> = none.failures.iter().map(|f| f.repository_id).collect();
        assert_eq!(named, HashSet::from([app, down]));
        for failure in &none.failures {
            assert_eq!(failure.kind, PullRequestFailureKind::Temporary);
            assert_eq!(failure.reason, "GitHub did not answer (502)");
            assert_eq!(failure.detail.as_deref(), Some(raw));
        }
        assert!(!serde_json::to_string(&none)?.contains("invalid input"));
        assert_eq!((none.next, none.total), (None, None));

        // The other callers are told the same, not that they asked wrongly.
        let stack = rig.service.pull_requests_stack(app, 15).await;
        let err = stack.err().ok_or_else(|| anyhow::anyhow!("no error"))?;
        assert_eq!(err.message(), "GitHub did not answer (502)");
        assert_eq!(err.code(), codes::INVALID);
        Ok(())
    }

    #[tokio::test]
    async fn a_forge_that_fails_later_keeps_its_place() -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        rig.repository("github.com", "acme/app").await?;
        let first = rig
            .search(Ask {
                limit: Some(2),
                ..Ask::default()
            })
            .await?;
        rig.clock.advance(Duration::from_secs(31));
        rig.fake.fail_pull_request_pages(Some("HTTP 504"));
        let more = |cursor| Ask {
            limit: Some(2),
            cursor,
            ..Ask::default()
        };
        let failed = rig.search(more(first.next)).await?;
        assert_eq!((failed.pull_requests.len(), failed.failures.len()), (0, 1));
        rig.fake.fail_pull_request_pages(None);
        let last = rig.search(more(failed.next)).await?;
        assert_eq!(last.pull_requests[0].number, 11);
        assert_eq!((last.next, last.total), (None, Some(3)));
        Ok(())
    }

    #[tokio::test]
    async fn a_sign_in_failure_is_not_asked_again() -> anyhow::Result<()> {
        let rig = Rig::new(FakeTracker::unreachable(IssueTrackerKind::GitHub)).await?;
        rig.repository("github.com", "acme/app").await?;
        let found = rig.search(Ask::default()).await?;
        assert_eq!(rig.fake.pull_request_asks().len(), 1);
        assert_eq!(found.failures[0].kind, PullRequestFailureKind::SignedOut);
        assert_eq!(
            found.failures[0].reason,
            "GitHub is not signed in: run `gh auth login`"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_cursor_fits_only_its_own_search() -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        rig.repository("github.com", "acme/app").await?;
        let first = rig
            .search(Ask {
                limit: Some(1),
                ..Ask::default()
            })
            .await?;
        let merged = PullRequestFilter {
            state: PullRequestStateFilter::Merged,
            ..PullRequestFilter::default()
        };
        for (cursor, filter) in [
            (first.next.clone(), merged),
            (Some("nonsense".to_owned()), PullRequestFilter::default()),
        ] {
            let refused = rig
                .service
                .pull_requests_search(Some(filter), None, None, None, cursor, false)
                .await;
            let err = refused.err().ok_or_else(|| anyhow::anyhow!("no error"))?;
            assert_eq!(err.code(), codes::INVALID, "{err}");
        }
        // Another limit is no other search.
        let rest = rig
            .search(Ask {
                limit: Some(100),
                cursor: first.next,
                ..Ask::default()
            })
            .await?;
        assert_eq!((rest.pull_requests.len(), rest.next), (2, None));
        Ok(())
    }

    #[tokio::test]
    async fn what_a_forge_cannot_do_is_done_to_the_loaded_rows() -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        rig.repository("github.com", "acme/app").await?;
        rig.fake.leave_checks_filter();
        // The one that passed is the oldest of 30, past the first pages of 4.
        let mut pulls: Vec<_> = (1..=30).map(|n| pull(n, at(n))).collect();
        for one in &mut pulls {
            one.checks = Some(if one.number == 1 {
                PullRequestChecksState::Passing
            } else {
                PullRequestChecksState::Failing
            });
        }
        rig.fake.set_pull_requests(pulls);
        let passing = |cursor| Ask {
            filter: PullRequestFilter {
                checks: Some(PullRequestChecksState::Passing),
                ..PullRequestFilter::default()
            },
            limit: Some(4),
            cursor,
            ..Ask::default()
        };
        // Only so many pages are read for one answer: it is empty and goes on.
        let first = rig.search(passing(None)).await?;
        assert_eq!(rig.fake.pull_request_asks().len(), MAX_READS);
        assert_eq!((first.pull_requests.len(), first.total), (0, None));
        let second = rig.search(passing(first.next)).await?;
        assert_eq!(second.pull_requests[0].number, 1);
        assert_eq!(second.next, None);

        // By title, only what is loaded is in order, and the answer says so.
        let title = |limit| Ask {
            sort: PullRequestSort::Title,
            limit: Some(limit),
            ..Ask::default()
        };
        let some = rig.search(title(3)).await?;
        let numbers: Vec<_> = some.pull_requests.iter().map(|p| p.number).collect();
        assert_eq!((numbers, some.partial_sort), (vec![30, 29, 28], true));
        // With every row loaded it is the whole order.
        assert!(!rig.search(title(100)).await?.partial_sort);
        Ok(())
    }

    #[test]
    fn a_failure_is_told_by_its_kind() {
        use PullRequestFailureKind::{NotFound, Other, SignedOut, Temporary};
        let failed = |why: &str| IssueError::Failed(why.to_owned());
        for (err, kind, reason) in [
            (
                failed("gh: HTTP 504: 504 Gateway Timeout"),
                Temporary,
                "GitHub did not answer (504)",
            ),
            (
                failed("Something went wrong. This may be the result of a timeout"),
                Temporary,
                "GitHub did not answer (timed out)",
            ),
            (
                failed("error connecting to api.github.com"),
                Temporary,
                "GitHub could not be reached",
            ),
            (
                failed("no pull requests in acme/app-502"),
                Other,
                "GitHub could not list the pull requests",
            ),
            (
                IssueError::NotFound("gh: HTTP 404".to_owned()),
                NotFound,
                "GitHub does not have this repository, or this account cannot see it",
            ),
            (
                IssueError::Unavailable("GitHub is not signed in: run `gh auth login`".to_owned()),
                SignedOut,
                "GitHub is not signed in: run `gh auth login`",
            ),
        ] {
            let trouble = Trouble::of("GitHub", &err);
            assert_eq!((trouble.kind, trouble.reason.as_str()), (kind, reason));
        }
        let gone = "GitHub has no repository acme/x, or this account cannot see it";
        let trouble = Trouble::of_repository("GitHub", gone);
        assert_eq!((trouble.kind, trouble.reason.as_str()), (NotFound, gone));
    }

    #[tokio::test]
    async fn an_old_branch_is_linked_and_an_old_stack_built_under_many_newer_ones()
    -> anyhow::Result<()> {
        let rig = Rig::github().await?;
        let app = rig.repository("github.com", "acme/app").await?;
        let store = rig.service.store().clone();
        // #1 and #2 are a stack, under 250 newer pull requests, every other one merged.
        let mut pulls: Vec<_> = (1..=252).map(|n| pull(n, at(n))).collect();
        pulls[1].base = Some("change-1".to_owned());
        for one in pulls.iter_mut().skip(2).step_by(2) {
            one.state = RepositoryPullRequestState::Merged;
        }
        rig.fake.set_pull_requests(pulls);
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: app,
                kind: CheckoutKind::Worktree,
                path: rig._dir.path().join("wt").to_string_lossy().into_owned(),
                branch: Some("change-2".to_owned()),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout.id],
            })
            .await?;
        assert_eq!(rig.service.link_branch_pull_requests().await, 1);
        assert_eq!(store.chat_pull_requests(chat.id).await?[0].number, Some(2));

        let stack = rig.service.pull_requests_stack(app, 2).await?;
        let layers: Vec<_> = stack
            .iter()
            .flat_map(|stack| &stack.layers)
            .map(|layer| layer.number)
            .collect();
        assert_eq!(layers, [1, 2]);

        // A repository that cannot be read is worth one warning until it can be read again.
        let pages = &rig.service.pull_requests.pages;
        assert!(pages.newly_failing(app, true));
        assert!(!pages.newly_failing(app, true));
        assert!(!pages.newly_failing(app, false));
        assert!(pages.newly_failing(app, true));
        Ok(())
    }
}
