//! The Pull requests page (plan 01a2a1b0): the pull requests of every repository in one list, with
//! filter and sort menus, and saved views that keep a filter and an order under a name.
//!
//! The forges filter, order and page (plan 01a2b0b6): a change of filter or order asks for page
//! one again under a new generation, and Load more asks for the page after. While online only an
//! answer to the filter on show is drawn; away from the daemon the copy kept on the device is
//! narrowed here with the same [`apply_pull_request_filter`]. Saved views live in the daemon
//! (`pullRequests.views` and friends), so they come back after the app or the daemon restarts.
//!
//! The threads linked to a pull request are not asked for: the app joins the chat list's
//! `pull_requests` to the rows ([`LinkedThread`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use ot_client::domain::{
    ChatId, PullRequestChecksState, PullRequestFailureKind, PullRequestFilter, PullRequestQuery,
    PullRequestSearch, PullRequestSearchFailure, PullRequestSort, PullRequestSortOrder,
    PullRequestStateFilter, PullRequestVerdict, PullRequestViewId, RepositoryId,
    RepositoryPullRequest, RepositoryPullRequestState, SavedPullRequestView, UnixMillis,
    apply_pull_request_filter, compare_pull_requests,
};

use crate::app::Intent;
use crate::client::ClientFailure;
use crate::common::Tone;
use crate::effect::Effect;
use crate::pull_request_offline::SavedList;
use crate::route_toolbar::UnderlineTabView;

/// The longest a view's name may be (the daemon's own limit).
const NAME_MAX: usize = 80;

/// A thread whose pull request the page may list: what the chat list knows of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedThread {
    pub repository_id: RepositoryId,
    pub number: Option<u64>,
    pub url: String,
    pub chat_id: ChatId,
    pub title: String,
}

/// A repository the page may name, from the catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryName {
    pub id: RepositoryId,
    pub name: String,
    /// It has a remote, so a forge may list its pull requests.
    pub remote: bool,
}

/// Which part of the list a load asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullRequestsPart {
    /// Page one: its answer replaces the list.
    First,
    /// The page after, at the list's nth cursor.
    More { tail: usize },
    /// Page one of only the repositories that failed: its answer joins the list.
    Retry,
}

/// One `pullRequests.search` the page asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestsAsk {
    /// Echoed back: an answer to an older one is ignored.
    pub generation: u64,
    pub part: PullRequestsPart,
    pub filter: PullRequestFilter,
    pub sort: PullRequestSort,
    pub order: PullRequestSortOrder,
    pub cursor: Option<String>,
    /// Ask the forges even when otd kept the page: only the user's own refresh.
    pub refresh: bool,
}

/// What the user can do on the page. A UI sends these through `Intent::PullRequests`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullRequestsInput {
    /// Ask the forges again.
    Refresh,
    /// Add the next page to the list, or ask for it again after it failed.
    LoadMore,
    /// Ask again for only the repositories that could not be read.
    RetryFailed,
    /// Hide the notice about them until the user refreshes or one fails for another reason.
    DismissFailures,
    SetState {
        state: PullRequestStateFilter,
    },
    /// `None` clears the filter.
    SetAuthor {
        login: Option<String>,
    },
    SetReviewRequested {
        login: Option<String>,
    },
    ToggleRepository {
        repository_id: String,
    },
    ClearRepositories,
    SetChecks {
        checks: Option<PullRequestChecksState>,
    },
    SetSort {
        sort: PullRequestSort,
        order: PullRequestSortOrder,
    },
    /// The filter box's text, committed.
    QueryCommitted {
        text: String,
    },
    /// Back to the default filter and order (the active view stays chosen, now changed).
    ClearFilters,
    /// A view's tab; `None` is the default one.
    PickView {
        id: Option<String>,
    },
    /// Open the name form to save the current filter and order as a new view.
    StartSave,
    StartRename {
        id: String,
    },
    NameChanged {
        text: String,
    },
    CommitName,
    CancelName,
    /// Write the current filter and order into the active view.
    UpdateView,
    DeleteView {
        id: String,
    },
    /// Move a view one place earlier or later among the tabs.
    MoveView {
        id: String,
        later: bool,
    },
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The tab opened: load once.
    Opened,
    /// Ask again after reconnecting. The user's own refresh is [`PullRequestsInput::Refresh`].
    Refresh,
    Input(PullRequestsInput),
    Loaded {
        generation: u64,
        part: PullRequestsPart,
        search: Box<PullRequestSearch>,
    },
    LoadFailed {
        generation: u64,
        part: PullRequestsPart,
        failure: ClientFailure,
    },
    ViewsLoaded(Vec<SavedPullRequestView>),
    /// A view was saved: a new one becomes the active view.
    ViewSaved(Box<SavedPullRequestView>),
    ViewSaveFailed(String),
    ViewDeleted(PullRequestViewId),
    ViewsReordered(Vec<SavedPullRequestView>),
    ViewsFailed(String),
}

/// The name form: for a new view (`rename` is `None`) or a rename.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Naming {
    rename: Option<PullRequestViewId>,
    text: String,
    error: Option<String>,
}

/// One entry of a filter menu: what it says, whether it is chosen, and what picking it sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestMenuOption {
    pub label: String,
    pub selected: bool,
    pub input: PullRequestsInput,
}

/// A filter or sort menu in the toolbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestMenuView {
    /// `state`, `author`, `reviewer`, `repository`, `checks`, `sort` or `view`.
    pub id: String,
    pub label: String,
    pub options: Vec<PullRequestMenuOption>,
    /// The menu narrows the list (it is not the default pick).
    pub active: bool,
}

impl PullRequestMenuView {
    /// What is chosen, for a button with little room: the first pick and how many more there are.
    #[must_use]
    pub fn short_value(&self) -> String {
        let mut picks = self.options.iter().filter(|o| o.selected);
        let first = picks.next().map_or("", |o| o.label.as_str());
        match picks.count() {
            0 => first.to_owned(),
            more => format!("{first} +{more}"),
        }
    }

    /// The menu's name and everything chosen in it: "Repository: apex, docs".
    #[must_use]
    pub fn full_label(&self) -> String {
        let picks: Vec<&str> = self
            .options
            .iter()
            .filter(|o| o.selected)
            .map(|o| o.label.as_str())
            .collect();
        format!("{}: {}", self.label, picks.join(", "))
    }
}

/// A short status with its tone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestBadgeView {
    pub label: String,
    pub tone: Tone,
}

/// A button that sends an input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestSaveView {
    pub label: String,
    pub input: PullRequestsInput,
}

/// A thread linked to a row's pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestThreadView {
    pub title: String,
    pub open: Intent,
}

/// One pull request of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestRowView {
    /// `<repository>:<number>`.
    pub key: String,
    /// `#15`.
    pub number_label: String,
    pub title: String,
    pub repository: String,
    pub author: Option<String>,
    pub state_label: String,
    pub state_tone: Tone,
    pub draft: bool,
    /// "Approved", "Changes requested", "Review required"; `None` when the forge's listing does
    /// not say.
    pub review: Option<PullRequestBadgeView>,
    pub checks: Option<PullRequestBadgeView>,
    pub updated_label: Option<String>,
    pub threads: Vec<PullRequestThreadView>,
    /// Opens the pull request in the browser.
    pub open: Intent,
    /// "Work on PR": a thread on its branch; `None` when the repository is not known.
    pub work: Option<Intent>,
}

/// The name form as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestNameFormView {
    pub title: String,
    pub text: String,
    pub confirm_label: String,
    pub error: Option<String>,
}

/// Where the list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullRequestsPhase {
    /// The first load, a refresh or a change of filter: there are no rows.
    Loading,
    /// The next page is on its way, under the rows.
    LoadingMore,
    Ready,
    /// The list could not be loaded: `error` says why, and the rows are the last list for the same
    /// filter, if there is one (`stale_label`).
    Failed,
}

/// One repository whose pull requests could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestFailureView {
    pub repository: String,
    /// A sentence for people.
    pub reason: String,
    /// What the forge said, word for word.
    pub detail: Option<String>,
}

/// The one notice for every repository that could not be read. `RetryFailed` asks for them again
/// and `DismissFailures` hides it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestFailuresView {
    /// "3 repositories could not be read", or the one's name.
    pub summary: String,
    pub lines: Vec<PullRequestFailureView>,
    pub retrying: bool,
    /// The retry itself got no answer from the daemon.
    pub error: Option<String>,
}

/// The page as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestsView {
    pub phase: PullRequestsPhase,
    /// "Loading pull requests…" or "Refreshing pull requests…", while `phase` is `Loading`.
    pub loading_label: Option<String>,
    pub error: Option<String>,
    /// "Could not refresh. Showing the list from 2 h ago": the rows are an older answer.
    pub stale_label: Option<String>,
    /// The repositories that could not be read, unless dismissed.
    pub failures: Option<PullRequestFailuresView>,
    /// There is a page after the rows (`LoadMore`).
    pub can_load_more: bool,
    /// Why the last Load more failed; `LoadMore` asks again.
    pub more_error: Option<String>,
    /// The default tab, then each saved view in order.
    pub tabs: Vec<UnderlineTabView>,
    /// What picking each tab sends, in the tabs' order.
    pub tab_picks: Vec<PullRequestsInput>,
    pub menus: Vec<PullRequestMenuView>,
    /// Actions on the chosen saved view (rename, move, delete), when one is chosen.
    pub view_menu: Option<PullRequestMenuView>,
    pub query: String,
    pub rows: Vec<PullRequestRowView>,
    /// How many rows there are.
    pub total: u32,
    /// "50 of 463 pull requests"; empty while loading.
    pub count_label: String,
    pub empty_message: Option<String>,
    pub can_clear: bool,
    /// The daemon is away: the list is the copy kept on the device.
    pub offline: bool,
    /// When the list was fetched ("Fetched 3 min ago"), once it has been.
    pub fetched_label: Option<String>,
    /// "Save view" (new) or "Save changes" (to the chosen view), when the filter differs.
    pub save: Option<PullRequestSaveView>,
    pub name_form: Option<PullRequestNameFormView>,
}

/// A repository that could not be read, and the cursor it failed at when that was a later page.
#[derive(Clone, Debug, PartialEq)]
struct Failed {
    failure: PullRequestSearchFailure,
    tail: Option<usize>,
}

/// A place the list goes on from: the repositories it covers and the next page's cursor, none
/// once they are read to the end.
#[derive(Clone, Debug, PartialEq)]
struct Tail {
    repository_ids: Vec<RepositoryId>,
    next: Option<String>,
}

/// What the forges answered to one filter and order.
#[derive(Clone, Debug, PartialEq)]
struct Listing {
    filter: PullRequestFilter,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
    pulls: Vec<RepositoryPullRequest>,
    failures: Vec<Failed>,
    /// The first is the list's own; a retry of failed repositories adds one.
    tails: Vec<Tail>,
    total: Option<u64>,
    partial_sort: bool,
    capped: bool,
    fetched_at: UnixMillis,
    /// The rows are the answer before: this one held failures and no row.
    older: bool,
}

fn pull_key(pull: &RepositoryPullRequest) -> (Option<RepositoryId>, u64) {
    (pull.repository_id, pull.number)
}

impl Listing {
    fn has_more(&self) -> bool {
        self.tails.iter().any(|tail| tail.next.is_some())
    }

    /// Whether it is the page's default list, the one worth keeping on the device.
    fn is_default(&self) -> bool {
        is_default(&self.filter, self.sort, self.order)
    }

    fn to_saved(&self) -> SavedList {
        SavedList {
            pull_requests: self.pulls.clone(),
            fetched_at: self.fetched_at,
        }
    }

    /// Add the rows not listed yet, each in its place. A pull request named by its number stays
    /// first, as the daemon puts it.
    fn add_rows(&mut self, pulls: Vec<RepositoryPullRequest>) {
        let mut seen: HashSet<_> = self.pulls.iter().map(pull_key).collect();
        self.pulls
            .extend(pulls.into_iter().filter(|p| seen.insert(pull_key(p))));
        let named = match PullRequestQuery::parse(self.filter.text.as_deref().unwrap_or_default()) {
            PullRequestQuery::Number(number) => Some(number),
            _ => None,
        };
        let (sort, order) = (self.sort, self.order);
        self.pulls.sort_by(|a, b| {
            (Some(a.number) != named)
                .cmp(&(Some(b.number) != named))
                .then_with(|| compare_pull_requests(a, b, sort, order))
        });
    }

    fn add_failures(&mut self, failures: Vec<PullRequestSearchFailure>, tail: Option<usize>) {
        for failure in failures {
            self.failures
                .retain(|known| known.failure.repository_id != failure.repository_id);
            self.failures.push(Failed { failure, tail });
        }
    }

    fn count_label(&self) -> String {
        let shown = self.pulls.len();
        if !self.has_more() && !self.capped {
            return count(shown);
        }
        let label = match self.total {
            Some(total) if total > shown as u64 => format!("{shown} of {total} pull requests"),
            _ => format!("{shown}+ pull requests"),
        };
        if self.partial_sort {
            format!("{label}, sorted within the {shown} loaded")
        } else {
            label
        }
    }
}

fn count(shown: usize) -> String {
    match shown {
        1 => "1 pull request".to_owned(),
        n => format!("{n} pull requests"),
    }
}

/// Where page one of the filter on show is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Load {
    /// Not asked for since the app started or the connection came back.
    #[default]
    Idle,
    Loading,
    /// `listing` is the answer to the filter on show.
    Ready,
    Failed(String),
}

/// Where the page after is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct More {
    /// The answers still to come.
    pending: usize,
    error: Option<String>,
}

/// Where the retry of the failed repositories is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Retry {
    /// The repositories asked for, while it runs.
    asked: Option<Vec<RepositoryId>>,
    error: Option<String>,
}

/// The page's state.
#[derive(Clone, Debug, Default)]
pub struct PullRequestsPage {
    /// The last answer. Drawn only while it is one to the filter on show.
    listing: Option<Listing>,
    /// The default list as last fetched, for reading away from the daemon.
    kept: Option<SavedList>,
    load: Load,
    more: More,
    retry: Retry,
    /// The failures the user dismissed.
    dismissed: Vec<(RepositoryId, PullRequestFailureKind)>,
    /// Everyone the lists named so far, by lower-case login: a list holds one page of one filter,
    /// so its own people would leave a menu with only the one chosen.
    authors: BTreeMap<String, String>,
    reviewers: BTreeMap<String, String>,
    views: Vec<SavedPullRequestView>,
    filter: PullRequestFilter,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
    active: Option<PullRequestViewId>,
    /// Why the saved views could not be read or changed.
    views_error: Option<String>,
    generation: u64,
    naming: Option<Naming>,
    /// The daemon is away.
    offline: bool,
}

fn badge(label: &str, tone: Tone) -> PullRequestBadgeView {
    PullRequestBadgeView {
        label: label.to_owned(),
        tone,
    }
}

fn default_filter() -> PullRequestFilter {
    PullRequestFilter::default()
}

fn is_default(
    filter: &PullRequestFilter,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
) -> bool {
    *filter == default_filter()
        && sort == PullRequestSort::default()
        && order == PullRequestSortOrder::default()
}

fn lower(text: &str) -> String {
    text.to_lowercase()
}

fn time_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

/// The sort menu's entries: each names what it orders by and which way.
const SORTS: [(&str, PullRequestSort, PullRequestSortOrder); 8] = {
    use PullRequestSort::{Created, Number, Title, Updated};
    use PullRequestSortOrder::{Ascending, Descending};
    [
        ("Recently updated", Updated, Descending),
        ("Least recently updated", Updated, Ascending),
        ("Newest", Created, Descending),
        ("Oldest", Created, Ascending),
        ("Highest number", Number, Descending),
        ("Lowest number", Number, Ascending),
        ("Title A to Z", Title, Ascending),
        ("Title Z to A", Title, Descending),
    ]
};

const fn state_label(state: PullRequestStateFilter) -> &'static str {
    match state {
        PullRequestStateFilter::Open => "Open",
        PullRequestStateFilter::Merged => "Merged",
        PullRequestStateFilter::Closed => "Closed",
        PullRequestStateFilter::All => "All",
    }
}

const fn checks_label(state: PullRequestChecksState) -> &'static str {
    match state {
        PullRequestChecksState::Passing => "Passing",
        PullRequestChecksState::Failing => "Failing",
        PullRequestChecksState::Pending => "Pending",
    }
}

impl PullRequestsPage {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Take the list the device kept: read while the daemon is away, or when it cannot answer.
    pub fn restore(&mut self, saved: Option<SavedList>) {
        if let Some(saved) = saved {
            self.remember_people(&saved.pull_requests);
            self.kept = Some(saved);
        }
    }

    /// The list for the offline cache, once one has been fetched: the default one, since that is
    /// what the page opens on, or else the last.
    #[must_use]
    pub fn saved(&self) -> Option<SavedList> {
        let listing = self.listing.as_ref();
        listing
            .filter(|l| l.is_default())
            .map(Listing::to_saved)
            .or_else(|| self.kept.clone())
            .or_else(|| listing.map(Listing::to_saved))
    }

    pub fn set_online(&mut self, online: bool) {
        if online == !self.offline {
            return;
        }
        self.offline = !online;
        // What was on its way went with the connection, and what was read before it is not taken
        // for current after it.
        self.generation += 1;
        self.load = Load::Idle;
        self.more = More::default();
        self.retry = Retry::default();
    }

    fn remember_people(&mut self, pulls: &[RepositoryPullRequest]) {
        for pull in pulls {
            if let Some(author) = &pull.author {
                self.authors.insert(lower(author), author.clone());
            }
            for login in &pull.review_requested {
                self.reviewers.insert(lower(login), login.clone());
            }
        }
    }

    fn ask(
        &self,
        part: PullRequestsPart,
        cursor: Option<String>,
        refresh: bool,
    ) -> PullRequestsAsk {
        PullRequestsAsk {
            generation: self.generation,
            part,
            filter: self.filter.clone(),
            sort: self.sort,
            order: self.order,
            cursor,
            refresh,
        }
    }

    /// Ask for page one of the filter on show. The rows go until it answers.
    fn load(&mut self, refresh: bool) -> Vec<Effect> {
        if self.offline {
            return Vec::new();
        }
        self.generation += 1;
        self.load = Load::Loading;
        self.more = More::default();
        self.retry = Retry::default();
        vec![Effect::LoadPullRequestsPage(Box::new(self.ask(
            PullRequestsPart::First,
            None,
            refresh,
        )))]
    }

    /// Ask for page one and the saved views.
    fn reload(&mut self, refresh: bool) -> Vec<Effect> {
        let mut effects = self.load(refresh);
        if !effects.is_empty() {
            self.views_error = None;
            effects.push(Effect::LoadPullRequestViews);
        }
        effects
    }

    /// The user's own refresh: the forges are asked again, and what they dismissed may return.
    fn user_refresh(&mut self) -> Vec<Effect> {
        if !self.offline {
            self.dismissed.clear();
        }
        self.reload(true)
    }

    fn load_more(&mut self) -> Vec<Effect> {
        if self.offline || self.load != Load::Ready || self.more.pending > 0 {
            return Vec::new();
        }
        let Some(listing) = &self.listing else {
            return Vec::new();
        };
        let effects: Vec<Effect> = listing
            .tails
            .iter()
            .enumerate()
            .filter_map(|(tail, at)| {
                let next = at.next.clone()?;
                let mut ask = self.ask(PullRequestsPart::More { tail }, Some(next), false);
                ask.filter.repository_ids.clone_from(&at.repository_ids);
                Some(Effect::LoadPullRequestsPage(Box::new(ask)))
            })
            .collect();
        if !effects.is_empty() {
            self.more = More {
                pending: effects.len(),
                error: None,
            };
        }
        effects
    }

    /// The failures the notice names: those the user has not dismissed.
    fn noticed(&self) -> Vec<&PullRequestSearchFailure> {
        self.listing
            .iter()
            .filter(|_| !self.offline && self.load == Load::Ready)
            .flat_map(|l| &l.failures)
            .map(|f| &f.failure)
            .filter(|f| !self.dismissed.contains(&(f.repository_id, f.kind)))
            .collect()
    }

    fn retry_failed(&mut self) -> Vec<Effect> {
        let failed: Vec<RepositoryId> = self.noticed().iter().map(|f| f.repository_id).collect();
        if failed.is_empty() || self.retry.asked.is_some() {
            return Vec::new();
        }
        // A page with a failure is never kept by otd, so this does reach the forges.
        let mut ask = self.ask(PullRequestsPart::Retry, None, false);
        ask.filter.repository_ids.clone_from(&failed);
        self.retry = Retry {
            asked: Some(failed),
            error: None,
        };
        vec![Effect::LoadPullRequestsPage(Box::new(ask))]
    }

    fn dismiss_failures(&mut self) {
        let keys: Vec<_> = self
            .noticed()
            .iter()
            .map(|f| (f.repository_id, f.kind))
            .collect();
        self.dismissed.extend(keys);
    }

    fn answered(&mut self, part: PullRequestsPart, search: PullRequestSearch) {
        self.remember_people(&search.pull_requests);
        match part {
            PullRequestsPart::First => {
                let mut listing = Listing {
                    filter: self.filter.clone(),
                    sort: self.sort,
                    order: self.order,
                    pulls: search.pull_requests,
                    failures: Vec::new(),
                    tails: vec![Tail {
                        repository_ids: self.filter.repository_ids.clone(),
                        next: search.next,
                    }],
                    total: search.total,
                    partial_sort: search.partial_sort,
                    capped: search.capped,
                    fetched_at: UnixMillis::now(),
                    older: false,
                };
                listing.add_failures(search.failures, None);
                if listing.pulls.is_empty()
                    && !listing.failures.is_empty()
                    && !listing.has_more()
                    && let Some((pulls, fetched_at)) = self.last_list()
                    && !pulls.is_empty()
                {
                    listing.pulls = pulls;
                    listing.fetched_at = fetched_at;
                    listing.total = None;
                    listing.older = true;
                }
                let before = self.listing.replace(listing);
                if let Some(before) = before.filter(Listing::is_default) {
                    self.kept = Some(before.to_saved());
                }
                self.load = Load::Ready;
            }
            PullRequestsPart::More { tail } => {
                self.more.pending = self.more.pending.saturating_sub(1);
                let Some(listing) = &mut self.listing else {
                    return;
                };
                if let Some(at) = listing.tails.get_mut(tail) {
                    at.next = search.next;
                }
                // A forge that did not answer the page before is asked again with this one.
                listing.failures.retain(|f| {
                    f.tail != Some(tail) || f.failure.kind != PullRequestFailureKind::Temporary
                });
                listing.add_failures(search.failures, Some(tail));
                listing.partial_sort |= search.partial_sort;
                listing.capped |= search.capped;
                listing.add_rows(search.pull_requests);
            }
            PullRequestsPart::Retry => {
                let asked = self.retry.asked.take().unwrap_or_default();
                let Some(listing) = &mut self.listing else {
                    return;
                };
                listing
                    .failures
                    .retain(|f| !asked.contains(&f.failure.repository_id));
                let failed_again = !search.failures.is_empty();
                listing.add_failures(search.failures, None);
                if listing.older && !(failed_again && search.pull_requests.is_empty()) {
                    // An answer at last: the older rows go rather than mix with it.
                    listing.pulls.clear();
                    listing.fetched_at = UnixMillis::now();
                    listing.older = false;
                }
                listing.total = listing.total.zip(search.total).map(|(a, b)| a + b);
                // The two lists end at different places, so a later page of one may hold a row
                // that belongs among those loaded.
                listing.partial_sort |=
                    search.partial_sort || search.next.is_some() || listing.has_more();
                listing.capped |= search.capped;
                listing.tails.push(Tail {
                    repository_ids: asked,
                    next: search.next,
                });
                listing.add_rows(search.pull_requests);
            }
        }
    }

    fn unanswered(&mut self, part: PullRequestsPart, message: String) {
        match part {
            PullRequestsPart::First => self.load = Load::Failed(message),
            PullRequestsPart::More { .. } => {
                self.more.pending = self.more.pending.saturating_sub(1);
                self.more.error = Some(message);
            }
            PullRequestsPart::Retry => {
                self.retry = Retry {
                    asked: None,
                    error: Some(message),
                };
            }
        }
    }

    /// The chosen saved view.
    #[must_use]
    pub const fn active_view(&self) -> Option<PullRequestViewId> {
        self.active
    }

    /// The saved views, in order.
    #[must_use]
    pub fn views(&self) -> &[SavedPullRequestView] {
        &self.views
    }

    /// The filter, order and sort the list is under now.
    #[must_use]
    pub fn current(&self) -> (&PullRequestFilter, PullRequestSort, PullRequestSortOrder) {
        (&self.filter, self.sort, self.order)
    }

    fn dirty(&self) -> bool {
        match self
            .active
            .and_then(|id| self.views.iter().find(|v| v.id == id))
        {
            Some(view) => {
                view.filter != self.filter || view.sort != self.sort || view.order != self.order
            }
            None => !is_default(&self.filter, self.sort, self.order),
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => match self.load {
                Load::Loading | Load::Ready => Vec::new(),
                Load::Idle | Load::Failed(_) => self.reload(false),
            },
            Event::Refresh => self.reload(false),
            Event::Input(input) => self.input(input),
            Event::Loaded {
                generation,
                part,
                search,
            } => {
                if generation == self.generation {
                    self.answered(part, *search);
                }
                Vec::new()
            }
            Event::LoadFailed {
                generation,
                part,
                failure,
            } => {
                if generation == self.generation {
                    self.unanswered(part, failure.message);
                }
                Vec::new()
            }
            Event::ViewsLoaded(views) => {
                self.views_error = None;
                self.views = views;
                // A view deleted elsewhere no longer holds.
                if self
                    .active
                    .is_some_and(|id| !self.views.iter().any(|v| v.id == id))
                {
                    self.active = None;
                }
                Vec::new()
            }
            Event::ViewSaved(view) => {
                let view = *view;
                self.naming = None;
                self.active = Some(view.id);
                if let Some(at) = self.views.iter().position(|v| v.id == view.id) {
                    self.views[at] = view;
                } else {
                    self.views.push(view);
                }
                Vec::new()
            }
            Event::ViewSaveFailed(message) => {
                if let Some(naming) = &mut self.naming {
                    naming.error = Some(message);
                }
                Vec::new()
            }
            Event::ViewDeleted(id) => {
                self.views.retain(|v| v.id != id);
                if self.active == Some(id) {
                    self.active = None;
                }
                Vec::new()
            }
            Event::ViewsReordered(views) => {
                self.views = views;
                Vec::new()
            }
            Event::ViewsFailed(message) => {
                self.views_error = Some(message);
                Vec::new()
            }
        }
    }

    fn apply_view(&mut self, id: Option<PullRequestViewId>) {
        self.naming = None;
        match id.and_then(|id| self.views.iter().find(|v| v.id == id)) {
            Some(view) => {
                self.filter = view.filter.clone();
                self.sort = view.sort;
                self.order = view.order;
                self.active = Some(view.id);
            }
            None => {
                self.filter = default_filter();
                self.sort = PullRequestSort::default();
                self.order = PullRequestSortOrder::default();
                self.active = None;
            }
        }
    }

    fn input(&mut self, input: PullRequestsInput) -> Vec<Effect> {
        use PullRequestsInput as I;
        let before = (self.filter.clone(), self.sort, self.order);
        match input {
            I::Refresh => return self.user_refresh(),
            I::LoadMore => return self.load_more(),
            I::RetryFailed => return self.retry_failed(),
            I::DismissFailures => self.dismiss_failures(),
            I::SetState { state } => self.filter.state = state,
            I::SetAuthor { login } => self.filter.author = login,
            I::SetReviewRequested { login } => self.filter.review_requested = login,
            I::ToggleRepository { repository_id } => {
                let Ok(id) = repository_id.parse::<RepositoryId>() else {
                    return Vec::new();
                };
                if let Some(at) = self.filter.repository_ids.iter().position(|r| *r == id) {
                    self.filter.repository_ids.remove(at);
                } else {
                    self.filter.repository_ids.push(id);
                }
            }
            I::ClearRepositories => self.filter.repository_ids.clear(),
            I::SetChecks { checks } => self.filter.checks = checks,
            I::SetSort { sort, order } => (self.sort, self.order) = (sort, order),
            I::QueryCommitted { text } => {
                let text = text.trim();
                self.filter.text = (!text.is_empty()).then(|| text.to_owned());
            }
            I::ClearFilters => {
                self.filter = default_filter();
                self.sort = PullRequestSort::default();
                self.order = PullRequestSortOrder::default();
            }
            I::PickView { id } => self.apply_view(id.and_then(|id| id.parse().ok())),
            I::StartSave => {
                self.naming = Some(Naming {
                    rename: None,
                    text: String::new(),
                    error: None,
                });
            }
            I::StartRename { id } => {
                let Ok(id) = id.parse::<PullRequestViewId>() else {
                    return Vec::new();
                };
                if let Some(view) = self.views.iter().find(|v| v.id == id) {
                    self.naming = Some(Naming {
                        rename: Some(id),
                        text: view.name.clone(),
                        error: None,
                    });
                }
            }
            I::NameChanged { text } => {
                if let Some(naming) = &mut self.naming {
                    naming.text = text;
                    naming.error = None;
                }
            }
            I::CancelName => self.naming = None,
            I::CommitName => return self.commit_name(),
            I::UpdateView => {
                let Some(view) = self
                    .active
                    .and_then(|id| self.views.iter().find(|v| v.id == id))
                else {
                    return Vec::new();
                };
                return vec![Effect::SavePullRequestView {
                    id: Some(view.id),
                    name: view.name.clone(),
                    filter: self.filter.clone(),
                    sort: self.sort,
                    order: self.order,
                }];
            }
            I::DeleteView { id } => {
                return match id.parse() {
                    Ok(id) => vec![Effect::DeletePullRequestView { id }],
                    Err(_) => Vec::new(),
                };
            }
            I::MoveView { id, later } => {
                let Ok(id) = id.parse::<PullRequestViewId>() else {
                    return Vec::new();
                };
                let mut ids: Vec<PullRequestViewId> = self.views.iter().map(|v| v.id).collect();
                let Some(at) = ids.iter().position(|v| *v == id) else {
                    return Vec::new();
                };
                let to = if later {
                    (at + 1).min(ids.len() - 1)
                } else {
                    at.saturating_sub(1)
                };
                if to == at {
                    return Vec::new();
                }
                ids.swap(at, to);
                // Shown at once; the daemon's answer settles it.
                self.views.swap(at, to);
                return vec![Effect::ReorderPullRequestViews { ids }];
            }
        }
        if before == (self.filter.clone(), self.sort, self.order) {
            Vec::new()
        } else {
            self.load(false)
        }
    }

    fn commit_name(&mut self) -> Vec<Effect> {
        let Some(naming) = &mut self.naming else {
            return Vec::new();
        };
        let name = naming.text.trim().to_owned();
        if name.is_empty() || name.chars().count() > NAME_MAX {
            naming.error = Some(format!("A view's name is 1 to {NAME_MAX} characters"));
            return Vec::new();
        }
        let (id, filter, sort, order) = match naming.rename {
            // A rename keeps what the view held, not what the list shows now.
            Some(id) => match self.views.iter().find(|v| v.id == id) {
                Some(view) => (Some(id), view.filter.clone(), view.sort, view.order),
                None => {
                    self.naming = None;
                    return Vec::new();
                }
            },
            None => (None, self.filter.clone(), self.sort, self.order),
        };
        vec![Effect::SavePullRequestView {
            id,
            name,
            filter,
            sort,
            order,
        }]
    }

    /// The last list for the filter on show, for when a refresh brings none.
    fn last_list(&self) -> Option<(Vec<RepositoryPullRequest>, UnixMillis)> {
        self.listing
            .as_ref()
            .filter(|l| l.filter == self.filter && l.sort == self.sort && l.order == self.order)
            .map(|l| (l.pulls.clone(), l.fetched_at))
            .or_else(|| {
                self.kept
                    .as_ref()
                    .filter(|_| is_default(&self.filter, self.sort, self.order))
                    .map(|kept| (kept.pull_requests.clone(), kept.fetched_at))
            })
    }

    /// The rows to draw, and when they were fetched.
    fn shown(&self) -> Option<(Vec<RepositoryPullRequest>, UnixMillis)> {
        let current = self
            .listing
            .as_ref()
            .filter(|l| l.filter == self.filter && l.sort == self.sort && l.order == self.order)
            .map(|l| (l.pulls.clone(), l.fetched_at));
        let narrowed = |pulls: &[RepositoryPullRequest]| {
            apply_pull_request_filter(pulls.to_vec(), &self.filter, self.sort, self.order)
        };
        let kept = || {
            self.kept
                .as_ref()
                .map(|kept| (narrowed(&kept.pull_requests), kept.fetched_at))
        };
        if self.offline {
            // Neither list was asked for with this filter: the one that holds more of it.
            return current.or_else(|| {
                let last = self
                    .listing
                    .as_ref()
                    .map(|l| (narrowed(&l.pulls), l.fetched_at));
                match (last, kept()) {
                    (Some(last), Some(kept)) if kept.0.len() >= last.0.len() => Some(kept),
                    (last, kept) => last.or(kept),
                }
            });
        }
        match self.load {
            Load::Idle | Load::Loading => None,
            Load::Ready => current,
            Load::Failed(_) => current.or_else(|| {
                is_default(&self.filter, self.sort, self.order)
                    .then(kept)
                    .flatten()
            }),
        }
    }

    fn menu(
        &self,
        id: &str,
        label: &str,
        options: Vec<PullRequestMenuOption>,
        active: bool,
    ) -> PullRequestMenuView {
        PullRequestMenuView {
            id: id.to_owned(),
            label: label.to_owned(),
            options,
            active,
        }
    }

    fn menus(&self, repositories: &[RepositoryName]) -> Vec<PullRequestMenuView> {
        use PullRequestsInput as I;
        let option = |label: &str, selected: bool, input: I| PullRequestMenuOption {
            label: label.to_owned(),
            selected,
            input,
        };
        let state = [
            PullRequestStateFilter::Open,
            PullRequestStateFilter::Merged,
            PullRequestStateFilter::Closed,
            PullRequestStateFilter::All,
        ]
        .map(|s| {
            option(
                state_label(s),
                self.filter.state == s,
                I::SetState { state: s },
            )
        })
        .to_vec();

        let people = |seen: &BTreeMap<String, String>,
                      chosen: &Option<String>,
                      set: fn(Option<String>) -> I| {
            let mut logins = seen.clone();
            if let Some(chosen) = chosen {
                logins.entry(lower(chosen)).or_insert(chosen.clone());
            }
            let chosen = chosen.as_deref().map(lower);
            let mut options = vec![option("Anyone", chosen.is_none(), set(None))];
            options.extend(logins.into_iter().map(|(key, login)| {
                option(
                    &login,
                    chosen.as_ref() == Some(&key),
                    set(Some(login.clone())),
                )
            }));
            options
        };

        let named = repositories
            .iter()
            .filter(|r| r.remote || self.filter.repository_ids.contains(&r.id));
        let mut repository = vec![option(
            "Every repository",
            self.filter.repository_ids.is_empty(),
            I::ClearRepositories,
        )];
        repository.extend(named.map(|r| {
            option(
                &r.name,
                self.filter.repository_ids.contains(&r.id),
                I::ToggleRepository {
                    repository_id: r.id.to_string(),
                },
            )
        }));

        let mut checks = vec![option(
            "Any",
            self.filter.checks.is_none(),
            I::SetChecks { checks: None },
        )];
        checks.extend(
            [
                PullRequestChecksState::Passing,
                PullRequestChecksState::Failing,
                PullRequestChecksState::Pending,
            ]
            .map(|c| {
                option(
                    checks_label(c),
                    self.filter.checks == Some(c),
                    I::SetChecks { checks: Some(c) },
                )
            }),
        );

        let sort = SORTS
            .map(|(label, sort, order)| {
                option(
                    label,
                    self.sort == sort && self.order == order,
                    I::SetSort { sort, order },
                )
            })
            .to_vec();

        let author = people(&self.authors, &self.filter.author, |login| I::SetAuthor {
            login,
        });
        let reviewer = people(&self.reviewers, &self.filter.review_requested, |login| {
            I::SetReviewRequested { login }
        });
        vec![
            self.menu(
                "state",
                "State",
                state,
                self.filter.state != PullRequestStateFilter::Open,
            ),
            self.menu("author", "Author", author, self.filter.author.is_some()),
            self.menu(
                "reviewer",
                "Review requested",
                reviewer,
                self.filter.review_requested.is_some(),
            ),
            self.menu(
                "repository",
                "Repository",
                repository,
                !self.filter.repository_ids.is_empty(),
            ),
            self.menu("checks", "Checks", checks, self.filter.checks.is_some()),
            self.menu(
                "sort",
                "Sort",
                sort,
                self.sort != PullRequestSort::default()
                    || self.order != PullRequestSortOrder::default(),
            ),
        ]
    }

    fn view_menu(&self) -> Option<PullRequestMenuView> {
        use PullRequestsInput as I;
        let id = self.active?;
        let at = self.views.iter().position(|v| v.id == id)?;
        let action = |label: &str, input: I| PullRequestMenuOption {
            label: label.to_owned(),
            selected: false,
            input,
        };
        let key = id.to_string();
        let mut options = vec![action("Rename", I::StartRename { id: key.clone() })];
        if at > 0 {
            options.push(action(
                "Move earlier",
                I::MoveView {
                    id: key.clone(),
                    later: false,
                },
            ));
        }
        if at + 1 < self.views.len() {
            options.push(action(
                "Move later",
                I::MoveView {
                    id: key.clone(),
                    later: true,
                },
            ));
        }
        options.push(action("Delete", I::DeleteView { id: key }));
        Some(PullRequestMenuView {
            id: "view".to_owned(),
            label: "View".to_owned(),
            options,
            active: false,
        })
    }

    fn row(
        pull: &RepositoryPullRequest,
        repositories: &[RepositoryName],
        threads: &[LinkedThread],
        now_ms: i64,
    ) -> PullRequestRowView {
        let repository = pull
            .repository_id
            .and_then(|id| repositories.iter().find(|r| r.id == id))
            .map_or_else(String::new, |r| r.name.clone());
        let (state_label, state_tone) = match pull.state {
            RepositoryPullRequestState::Open => ("Open", Tone::Success),
            RepositoryPullRequestState::Merged => ("Merged", Tone::Active),
            RepositoryPullRequestState::Closed => ("Closed", Tone::Danger),
        };
        let review = pull.review.map(|v| match v {
            PullRequestVerdict::Approved => badge("Approved", Tone::Success),
            PullRequestVerdict::ChangesRequested => badge("Changes requested", Tone::Danger),
            PullRequestVerdict::ReviewRequired => badge("Review required", Tone::Warning),
        });
        let checks = pull.checks.map(|c| match c {
            PullRequestChecksState::Passing => badge("Checks passing", Tone::Success),
            PullRequestChecksState::Failing => badge("Checks failing", Tone::Danger),
            PullRequestChecksState::Pending => badge("Checks running", Tone::Warning),
        });
        let linked = threads
            .iter()
            .filter(|t| {
                Some(t.repository_id) == pull.repository_id
                    && (t.number == Some(pull.number) || t.url == pull.url)
            })
            .map(|t| PullRequestThreadView {
                title: t.title.clone(),
                open: Intent::OpenChat {
                    chat_id: Some(t.chat_id.to_string()),
                },
            })
            .collect();
        let updated_label = pull
            .updated_at
            .as_deref()
            .or(pull.created_at.as_deref())
            .and_then(time_ms)
            .map(|at| crate::automations::relative_time(now_ms, at));
        PullRequestRowView {
            key: format!(
                "{}:{}",
                pull.repository_id
                    .map_or_else(String::new, |id| id.to_string()),
                pull.number
            ),
            number_label: format!("#{}", pull.number),
            title: pull.title.clone(),
            repository,
            author: pull.author.clone(),
            state_label: state_label.to_owned(),
            state_tone,
            draft: pull.draft == Some(true),
            review,
            checks,
            updated_label,
            threads: linked,
            open: crate::pull_request_detail::open_intent(
                pull.repository_id,
                Some(pull.number),
                &pull.url,
            ),
            work: pull
                .repository_id
                .map(|id| crate::pull_request_detail::work_intent(id, pull.number)),
        }
    }

    /// The open pull requests the page has listed, newest first, as ⌘K rows (at most 30).
    #[must_use]
    pub fn commands(
        &self,
        repositories: &[RepositoryName],
    ) -> Vec<crate::commander::PullRequestCommand> {
        // The default list too, so a filter on the page does not empty the palette.
        let mut seen = BTreeSet::new();
        let mut open: Vec<&RepositoryPullRequest> = self
            .listing
            .iter()
            .flat_map(|l| &l.pulls)
            .chain(self.kept.iter().flat_map(|k| &k.pull_requests))
            .filter(|p| seen.insert(pull_key(p)))
            .filter(|p| p.state == RepositoryPullRequestState::Open)
            .collect();
        open.sort_by(|a, b| {
            (b.updated_at.as_ref().or(b.created_at.as_ref()))
                .cmp(&a.updated_at.as_ref().or(a.created_at.as_ref()))
        });
        open.into_iter()
            .filter_map(|pull| {
                let id = pull.repository_id?;
                Some(crate::commander::PullRequestCommand {
                    repository_id: id.to_string(),
                    repository: repositories
                        .iter()
                        .find(|r| r.id == id)
                        .map_or_else(String::new, |r| r.name.clone()),
                    number: pull.number,
                    title: pull.title.clone(),
                })
            })
            .take(30)
            .collect()
    }

    /// The one notice for the repositories that could not be read.
    fn failures_view(&self, repositories: &[RepositoryName]) -> Option<PullRequestFailuresView> {
        let lines: Vec<PullRequestFailureView> = self
            .noticed()
            .into_iter()
            .map(|f| PullRequestFailureView {
                repository: repositories
                    .iter()
                    .find(|r| r.id == f.repository_id)
                    .map_or_else(|| f.repository_id.to_string(), |r| r.name.clone()),
                reason: f.reason.clone(),
                detail: f.detail.clone(),
            })
            .collect();
        let summary = match lines.as_slice() {
            [] => return None,
            [only] => format!("{} could not be read", only.repository),
            many => format!("{} repositories could not be read", many.len()),
        };
        Some(PullRequestFailuresView {
            summary,
            lines,
            retrying: self.retry.asked.is_some(),
            error: self.retry.error.clone(),
        })
    }

    /// Why there are no rows, once that is known.
    fn empty_message(&self, listed: bool) -> Option<String> {
        if self.offline {
            return Some(
                if listed {
                    "No pull requests in the copy on this device match these filters."
                } else {
                    "No pull requests are kept on this device yet."
                }
                .to_owned(),
            );
        }
        if self.load != Load::Ready {
            return None;
        }
        let listing = self.listing.as_ref()?;
        Some(
            if listing.has_more() {
                "No pull requests match these filters so far. Load more to keep looking."
            } else if !listing.failures.is_empty() {
                "No pull requests found in the repositories that could be read."
            } else if self.filter == default_filter() {
                "No open pull requests in any repository with a forge remote."
            } else {
                "No pull requests match these filters."
            }
            .to_owned(),
        )
    }

    /// The page as drawn: `repositories` name the rows' repositories, `threads` are the chat
    /// list's pull requests, `now_ms` dates the rows.
    #[must_use]
    pub fn view(
        &self,
        repositories: &[RepositoryName],
        threads: &[LinkedThread],
        now_ms: i64,
    ) -> PullRequestsView {
        let shown = self.shown();
        let fetched_at = shown.as_ref().map(|(_, at)| *at);
        // The caller's clock can be read just before the answer came: that is no time to come.
        let now_ms = fetched_at.map_or(now_ms, |at| now_ms.max(at.0.saturating_add(1)));
        let rows: Vec<PullRequestRowView> = shown
            .iter()
            .flat_map(|(pulls, _)| pulls)
            .map(|p| Self::row(p, repositories, threads, now_ms))
            .collect();
        let mut tabs = vec![UnderlineTabView::new(
            "Default view",
            None,
            self.active.is_none(),
        )];
        tabs.extend(
            self.views
                .iter()
                .map(|v| UnderlineTabView::new(v.name.clone(), None, self.active == Some(v.id))),
        );
        let mut tab_picks = vec![PullRequestsInput::PickView { id: None }];
        tab_picks.extend(self.views.iter().map(|v| PullRequestsInput::PickView {
            id: Some(v.id.to_string()),
        }));
        let total = u32::try_from(rows.len()).unwrap_or(u32::MAX);
        let phase = match self.load {
            _ if self.offline => PullRequestsPhase::Ready,
            Load::Idle | Load::Loading => PullRequestsPhase::Loading,
            Load::Ready if self.more.pending > 0 => PullRequestsPhase::LoadingMore,
            Load::Ready => PullRequestsPhase::Ready,
            Load::Failed(_) => PullRequestsPhase::Failed,
        };
        let ready = self
            .listing
            .as_ref()
            .filter(|_| !self.offline && self.load == Load::Ready);
        let count_label = match (ready, fetched_at) {
            (Some(listing), _) => listing.count_label(),
            (None, Some(_)) => count(rows.len()),
            (None, None) => String::new(),
        };
        let loading_label = (phase == PullRequestsPhase::Loading).then(|| {
            // A list for this filter was on show: this is a refresh of it.
            let again = self.listing.as_ref().is_some_and(|l| {
                l.filter == self.filter && l.sort == self.sort && l.order == self.order
            });
            if again {
                "Refreshing pull requests…"
            } else {
                "Loading pull requests…"
            }
            .to_owned()
        });
        let failed = match &self.load {
            Load::Failed(message) if !self.offline => Some(message.clone()),
            _ => None,
        };
        let older = failed.is_some() || ready.is_some_and(|l| l.older);
        let stale_label = fetched_at.filter(|_| older).map(|at| {
            format!(
                "Could not refresh. Showing the list from {}",
                crate::automations::relative_time(now_ms, at.0)
            )
        });
        let can_clear = !is_default(&self.filter, self.sort, self.order);
        let save = if self.naming.is_some() || !self.dirty() {
            None
        } else if self.active.is_some() {
            Some(PullRequestSaveView {
                label: "Save changes".to_owned(),
                input: PullRequestsInput::UpdateView,
            })
        } else {
            Some(PullRequestSaveView {
                label: "Save view".to_owned(),
                input: PullRequestsInput::StartSave,
            })
        };
        let empty_message = rows
            .is_empty()
            .then(|| self.empty_message(fetched_at.is_some()))
            .flatten();
        let name_form = self.naming.as_ref().map(|n| PullRequestNameFormView {
            title: if n.rename.is_some() {
                "Rename view".to_owned()
            } else {
                "Save view as".to_owned()
            },
            text: n.text.clone(),
            confirm_label: if n.rename.is_some() { "Rename" } else { "Save" }.to_owned(),
            error: n.error.clone(),
        });
        PullRequestsView {
            phase,
            loading_label,
            error: failed.or_else(|| self.views_error.clone()),
            stale_label,
            failures: self.failures_view(repositories),
            can_load_more: ready.is_some_and(Listing::has_more),
            more_error: self.more.error.clone(),
            tabs,
            tab_picks,
            menus: self.menus(repositories),
            view_menu: self.view_menu(),
            query: self.filter.text.clone().unwrap_or_default(),
            rows,
            total,
            count_label,
            empty_message,
            can_clear,
            offline: self.offline,
            fetched_label: fetched_at
                .map(|at| crate::pull_request_detail::fetched_label(now_ms, at)),
            save,
            name_form,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(n: u128) -> RepositoryId {
        RepositoryId::from(uuid::Uuid::from_u128(n))
    }

    fn pull(repo: RepositoryId, number: u64, title: &str) -> RepositoryPullRequest {
        RepositoryPullRequest {
            number,
            title: title.to_owned(),
            state: RepositoryPullRequestState::Open,
            author: Some("alice".to_owned()),
            url: format!("https://example.test/{repo}/pull/{number}"),
            repository_id: Some(repo),
            updated_at: Some(format!("2026-12-{number:02}T09:00:00Z")),
            ..RepositoryPullRequest::default()
        }
    }

    /// The asks among `effects`.
    fn asks(effects: &[Effect]) -> Vec<PullRequestsAsk> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::LoadPullRequestsPage(ask) => Some((**ask).clone()),
                _ => None,
            })
            .collect()
    }

    /// The only ask among `effects`.
    fn ask(effects: &[Effect]) -> PullRequestsAsk {
        let asks = asks(effects);
        assert_eq!(asks.len(), 1, "{effects:?}");
        asks[0].clone()
    }

    fn send(page: &mut PullRequestsPage, input: PullRequestsInput) -> Vec<Effect> {
        page.update(Event::Input(input))
    }

    fn found(pulls: Vec<RepositoryPullRequest>) -> PullRequestSearch {
        PullRequestSearch {
            pull_requests: pulls,
            ..PullRequestSearch::default()
        }
    }

    fn failing(ids: &[u128], kind: PullRequestFailureKind) -> Vec<PullRequestSearchFailure> {
        ids.iter()
            .map(|id| PullRequestSearchFailure {
                repository_id: repository(*id),
                reason: "GitHub did not answer (502)".to_owned(),
                kind,
                detail: Some("HTTP 502".to_owned()),
            })
            .collect()
    }

    fn answer(page: &mut PullRequestsPage, ask: &PullRequestsAsk, search: PullRequestSearch) {
        page.update(Event::Loaded {
            generation: ask.generation,
            part: ask.part,
            search: Box::new(search),
        });
    }

    fn fail(page: &mut PullRequestsPage, ask: &PullRequestsAsk) {
        page.update(Event::LoadFailed {
            generation: ask.generation,
            part: ask.part,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "it broke"),
        });
    }

    fn opened(search: PullRequestSearch) -> PullRequestsPage {
        let mut page = PullRequestsPage::new();
        let first = ask(&page.update(Event::Opened));
        assert_eq!((first.generation, first.refresh), (1, false));
        answer(&mut page, &first, search);
        page
    }

    fn loaded(pulls: Vec<RepositoryPullRequest>) -> PullRequestsPage {
        // In the order the daemon answers in.
        opened(found(apply_pull_request_filter(
            pulls,
            &default_filter(),
            PullRequestSort::default(),
            PullRequestSortOrder::default(),
        )))
    }

    fn view(page: &PullRequestsPage) -> PullRequestsView {
        page.view(&repos(), &[], 0)
    }

    fn author(login: &str) -> PullRequestsInput {
        PullRequestsInput::SetAuthor {
            login: Some(login.to_owned()),
        }
    }

    fn names(page: &PullRequestsPage, repos: &[RepositoryName]) -> Vec<String> {
        page.view(repos, &[], 0)
            .rows
            .into_iter()
            .map(|r| format!("{}{}", r.repository, r.number_label))
            .collect()
    }

    fn repos() -> Vec<RepositoryName> {
        vec![
            RepositoryName {
                id: repository(1),
                name: "apex".to_owned(),
                remote: true,
            },
            RepositoryName {
                id: repository(2),
                name: "docs".to_owned(),
                remote: true,
            },
        ]
    }

    #[test]
    fn one_list_holds_the_pull_requests_of_every_repository() {
        let page = loaded(vec![
            pull(repository(1), 3, "Speed up"),
            pull(repository(2), 4, "Fix typos"),
        ]);
        assert_eq!(names(&page, &repos()), ["docs#4", "apex#3"]);
        // Drawn with a clock read before the answer came.
        assert_eq!(
            view(&page).fetched_label.as_deref(),
            Some("Fetched just now")
        );
    }

    #[test]
    fn the_last_list_is_kept_with_its_time_and_read_offline_then_read_again_online() {
        let page = loaded(vec![
            pull(repository(1), 3, "Speed up"),
            pull(repository(2), 4, "Fix typos"),
        ]);
        let saved = page.saved().expect("a fetched list is kept");
        assert_eq!(saved.pull_requests.len(), 2);

        let mut next = PullRequestsPage::new();
        next.restore(Some(saved.clone()));
        next.set_online(false);
        assert!(next.update(Event::Opened).is_empty(), "no daemon to ask");
        let view = next.view(&repos(), &[], saved.fetched_at.0 + 2 * 60 * 60 * 1000);
        assert!(view.offline && view.phase == PullRequestsPhase::Ready);
        assert_eq!(view.rows.len(), 2);
        assert_eq!(view.fetched_label.as_deref(), Some("Fetched 2 h ago"));

        // Back online the saved copy is not taken for a fresh one: opening asks again.
        next.set_online(true);
        assert!(names(&next, &repos()).is_empty());
        ask(&next.update(Event::Opened));
        assert_eq!(PullRequestsPage::new().saved(), None);
    }

    #[test]
    fn online_no_old_row_is_shown_until_the_new_answer_arrives() {
        let mut page = loaded(vec![pull(repository(1), 3, "Speed up")]);
        let expect_loading = |page: &PullRequestsPage, label: &str| {
            let view = view(page);
            assert_eq!(view.phase, PullRequestsPhase::Loading);
            assert_eq!(view.loading_label.as_deref(), Some(label));
            assert!(view.rows.is_empty() && view.count_label.is_empty());
            assert_eq!((view.empty_message, view.fetched_label), (None, None));
        };
        let refresh = ask(&send(&mut page, PullRequestsInput::Refresh));
        assert!(refresh.refresh, "the user's own refresh reaches the forges");
        expect_loading(&page, "Refreshing pull requests…");
        answer(
            &mut page,
            &refresh,
            found(vec![pull(repository(1), 4, "New")]),
        );
        assert_eq!(names(&page, &repos()), ["apex#4"]);

        let filtered = ask(&send(&mut page, author("bob")));
        assert_eq!(filtered.filter.author.as_deref(), Some("bob"));
        assert!(!filtered.refresh);
        expect_loading(&page, "Loading pull requests…");
        answer(&mut page, &filtered, found(Vec::new()));
        assert_eq!(view(&page).phase, PullRequestsPhase::Ready);

        // The same choice again asks nothing; reconnecting asks without `refresh`.
        assert!(send(&mut page, author("bob")).is_empty());
        page.set_online(false);
        page.set_online(true);
        expect_loading(&page, "Refreshing pull requests…");
        assert!(!ask(&page.update(Event::Refresh)).refresh);
    }

    #[test]
    fn at_launch_the_restored_list_waits_for_an_answer_that_fails_or_for_offline() {
        let saved = SavedList {
            pull_requests: vec![pull(repository(1), 3, "Speed up")],
            fetched_at: UnixMillis(0),
        };
        let mut page = PullRequestsPage::new();
        page.restore(Some(saved));
        assert!(view(&page).rows.is_empty());
        let first = ask(&page.update(Event::Opened));
        assert!(view(&page).rows.is_empty());
        fail(&mut page, &first);
        let view = page.view(&repos(), &[], 2 * 60 * 60 * 1000);
        assert_eq!(view.phase, PullRequestsPhase::Failed);
        assert_eq!(view.rows.len(), 1);
        assert_eq!(
            view.stale_label.as_deref(),
            Some("Could not refresh. Showing the list from 2 h ago")
        );
    }

    #[test]
    fn a_failed_load_shows_the_last_list_only_for_the_same_filter() {
        let mut page = loaded(vec![pull(repository(1), 3, "Speed up")]);
        let refresh = ask(&send(&mut page, PullRequestsInput::Refresh));
        fail(&mut page, &refresh);
        assert_eq!(names(&page, &repos()), ["apex#3"]);
        assert_eq!(view(&page).error.as_deref(), Some("it broke"));
        assert!(view(&page).stale_label.is_some());

        let other = ask(&send(&mut page, author("alice")));
        fail(&mut page, &other);
        let view = view(&page);
        assert_eq!(view.phase, PullRequestsPhase::Failed);
        assert!(view.rows.is_empty() && view.stale_label.is_none());
    }

    #[test]
    fn a_refresh_every_repository_fails_keeps_the_last_list_until_a_retry_answers() {
        let down = || PullRequestSearch {
            failures: failing(&[1, 2], PullRequestFailureKind::Temporary),
            ..PullRequestSearch::default()
        };
        let mut page = loaded(vec![pull(repository(1), 3, "Speed up")]);
        for _ in 0..2 {
            let refresh = ask(&send(&mut page, PullRequestsInput::Refresh));
            answer(&mut page, &refresh, down());
            assert_eq!(names(&page, &repos()), ["apex#3"]);
            assert!(view(&page).stale_label.is_some() && view(&page).failures.is_some());
        }
        let retry = ask(&send(&mut page, PullRequestsInput::RetryFailed));
        answer(&mut page, &retry, down());
        assert_eq!(names(&page, &repos()), ["apex#3"]);
        let retry = ask(&send(&mut page, PullRequestsInput::RetryFailed));
        answer(
            &mut page,
            &retry,
            found(vec![pull(repository(2), 4, "New")]),
        );
        assert_eq!(names(&page, &repos()), ["docs#4"], "the older rows went");
        assert_eq!(view(&page).stale_label, None);

        // Another filter has no list of its own to go back to.
        let other = ask(&send(&mut page, author("alice")));
        answer(&mut page, &other, down());
        assert!(view(&page).rows.is_empty() && view(&page).stale_label.is_none());
    }

    #[test]
    fn an_answer_to_an_earlier_filter_never_replaces_a_newer_one() {
        let mut page = loaded(Vec::new());
        let old = ask(&send(&mut page, author("alice")));
        let new = ask(&send(&mut page, author("bob")));
        answer(&mut page, &old, found(vec![pull(repository(1), 3, "Old")]));
        assert_eq!(view(&page).phase, PullRequestsPhase::Loading);
        answer(&mut page, &new, found(vec![pull(repository(1), 4, "New")]));
        answer(&mut page, &old, found(vec![pull(repository(1), 3, "Old")]));
        fail(&mut page, &old);
        assert_eq!(names(&page, &repos()), ["apex#4"]);
        assert_eq!(view(&page).phase, PullRequestsPhase::Ready);
    }

    #[test]
    fn load_more_appends_without_repeats_and_keeps_the_list_when_it_fails() {
        let repo = repository(1);
        let mut page = opened(PullRequestSearch {
            next: Some("two".to_owned()),
            total: Some(3),
            ..found(vec![pull(repo, 9, "Nine"), pull(repo, 8, "Eight")])
        });
        assert_eq!(view(&page).count_label, "2 of 3 pull requests");
        assert!(view(&page).can_load_more);

        let more = ask(&send(&mut page, PullRequestsInput::LoadMore));
        assert_eq!(more.cursor.as_deref(), Some("two"));
        assert_eq!(view(&page).phase, PullRequestsPhase::LoadingMore);
        assert_eq!(view(&page).rows.len(), 2);
        assert!(send(&mut page, PullRequestsInput::LoadMore).is_empty());
        fail(&mut page, &more);
        let failed = view(&page);
        assert_eq!(failed.phase, PullRequestsPhase::Ready);
        assert_eq!(failed.rows.len(), 2);
        assert_eq!(failed.more_error.as_deref(), Some("it broke"));
        assert!(failed.can_load_more, "it can be tried again");

        let again = ask(&send(&mut page, PullRequestsInput::LoadMore));
        assert_eq!(view(&page).more_error, None);
        answer(
            &mut page,
            &again,
            found(vec![pull(repo, 8, "Eight"), pull(repo, 7, "Seven")]),
        );
        assert_eq!(names(&page, &repos()), ["apex#9", "apex#8", "apex#7"]);
        assert_eq!(view(&page).count_label, "3 pull requests");
        assert!(!view(&page).can_load_more);
    }

    #[test]
    fn the_count_says_when_the_total_is_unknown_and_when_only_loaded_rows_are_sorted() {
        let search = PullRequestSearch {
            next: Some("two".to_owned()),
            partial_sort: true,
            ..found(vec![pull(repository(1), 3, "Speed up")])
        };
        let mut page = opened(search.clone());
        assert_eq!(
            view(&page).count_label,
            "1+ pull requests, sorted within the 1 loaded"
        );
        // Every row is loaded: the order is a true one.
        let more = ask(&send(&mut page, PullRequestsInput::LoadMore));
        answer(&mut page, &more, found(Vec::new()));
        assert_eq!(view(&page).count_label, "1 pull request");
    }

    #[test]
    fn dismissed_failures_stay_hidden_until_the_user_refreshes_or_the_reason_changes() {
        use PullRequestFailureKind::{SignedOut, Temporary};
        let down = |kind| PullRequestSearch {
            failures: failing(&[1, 2], kind),
            ..PullRequestSearch::default()
        };
        let mut page = opened(down(Temporary));
        let notice = view(&page).failures.expect("a notice");
        assert_eq!(notice.summary, "2 repositories could not be read");
        assert_eq!(notice.lines[0].repository, "apex");
        assert_eq!(notice.lines[0].reason, "GitHub did not answer (502)");
        assert_eq!(notice.lines[0].detail.as_deref(), Some("HTTP 502"));

        send(&mut page, PullRequestsInput::DismissFailures);
        assert_eq!(view(&page).failures, None);
        let auto = ask(&page.update(Event::Refresh));
        answer(&mut page, &auto, down(Temporary));
        assert_eq!(view(&page).failures, None);

        let auto = ask(&page.update(Event::Refresh));
        answer(&mut page, &auto, down(SignedOut));
        assert!(view(&page).failures.is_some(), "another reason");
        send(&mut page, PullRequestsInput::DismissFailures);

        let refresh = ask(&send(&mut page, PullRequestsInput::Refresh));
        answer(&mut page, &refresh, down(Temporary));
        assert!(view(&page).failures.is_some());

        // The next launch, online or not, knows nothing of them.
        let mut next = PullRequestsPage::new();
        next.restore(page.saved());
        assert_eq!(view(&next).failures, None);
        next.set_online(false);
        assert_eq!(view(&next).failures, None);
    }

    #[test]
    fn a_dismissal_holds_across_load_more() {
        let mut page = opened(PullRequestSearch {
            next: Some("two".to_owned()),
            failures: failing(&[2], PullRequestFailureKind::Temporary),
            ..found(vec![pull(repository(1), 9, "Nine")])
        });
        assert_eq!(
            view(&page).failures.expect("a notice").summary,
            "docs could not be read"
        );
        send(&mut page, PullRequestsInput::DismissFailures);
        let more = ask(&send(&mut page, PullRequestsInput::LoadMore));
        answer(
            &mut page,
            &more,
            PullRequestSearch {
                failures: failing(&[2], PullRequestFailureKind::Temporary),
                ..found(vec![pull(repository(1), 8, "Eight")])
            },
        );
        assert_eq!(view(&page).failures, None);
        assert_eq!(view(&page).rows.len(), 2);
    }

    #[test]
    fn retry_asks_only_the_failed_repositories_and_keeps_the_other_rows() {
        let mut page = opened(PullRequestSearch {
            next: Some("main-two".to_owned()),
            total: Some(5),
            failures: failing(&[2], PullRequestFailureKind::Temporary),
            ..found(vec![
                pull(repository(1), 9, "Nine"),
                pull(repository(1), 7, "Seven"),
            ])
        });
        let retry = ask(&send(&mut page, PullRequestsInput::RetryFailed));
        assert_eq!(retry.filter.repository_ids, [repository(2)]);
        assert_eq!(retry.cursor, None);
        assert_eq!(view(&page).rows.len(), 2, "the rows stay");
        assert!(view(&page).failures.expect("a notice").retrying);
        assert!(send(&mut page, PullRequestsInput::RetryFailed).is_empty());
        fail(&mut page, &retry);
        let notice = view(&page).failures.expect("still failed");
        assert_eq!(
            (notice.retrying, notice.error.as_deref()),
            (false, Some("it broke"))
        );

        let retry = ask(&send(&mut page, PullRequestsInput::RetryFailed));
        answer(
            &mut page,
            &retry,
            PullRequestSearch {
                next: Some("docs-two".to_owned()),
                total: Some(2),
                ..found(vec![pull(repository(2), 8, "Eight")])
            },
        );
        assert_eq!(names(&page, &repos()), ["apex#9", "docs#8", "apex#7"]);
        assert_eq!(view(&page).failures, None);
        assert!(view(&page).count_label.starts_with("3 of 7 pull requests"));

        // Both lists go on, each at its own place and over its own repositories.
        let more = asks(&send(&mut page, PullRequestsInput::LoadMore));
        let places: Vec<_> = more
            .iter()
            .map(|a| (a.cursor.as_deref(), a.filter.repository_ids.clone()))
            .collect();
        assert_eq!(
            places,
            [
                (Some("main-two"), Vec::new()),
                (Some("docs-two"), vec![repository(2)])
            ]
        );
        answer(&mut page, &more[0], found(Vec::new()));
        assert_eq!(view(&page).phase, PullRequestsPhase::LoadingMore);
        answer(
            &mut page,
            &more[1],
            found(vec![pull(repository(2), 6, "Six")]),
        );
        assert_eq!(view(&page).count_label, "4 pull requests");
    }

    #[test]
    fn choosing_an_author_leaves_the_others_and_every_repository_in_the_menus() {
        let mut bobs = pull(repository(1), 4, "Fix typos");
        bobs.author = Some("bob".to_owned());
        let mut page = loaded(vec![pull(repository(1), 3, "Speed up"), bobs]);
        let chosen = ask(&send(&mut page, author("alice")));
        let options = |page: &PullRequestsPage, id: &str| -> Vec<(String, bool)> {
            view(page)
                .menus
                .into_iter()
                .find(|m| m.id == id)
                .map(|m| m.options)
                .unwrap_or_default()
                .into_iter()
                .map(|o| (o.label, o.selected))
                .collect()
        };
        let expected = [("Anyone", false), ("alice", true), ("bob", false)]
            .map(|(label, selected)| (label.to_owned(), selected));
        assert_eq!(options(&page, "author"), expected);
        answer(
            &mut page,
            &chosen,
            found(vec![pull(repository(1), 3, "Speed up")]),
        );
        assert_eq!(options(&page, "author"), expected);
        // `docs` has no row, and is offered all the same.
        assert_eq!(options(&page, "repository").len(), 3);
    }

    #[test]
    fn a_menu_says_what_is_chosen_shortly_and_in_full() {
        let mut page = loaded(Vec::new());
        let menu = |page: &PullRequestsPage| {
            view(page)
                .menus
                .into_iter()
                .find(|m| m.id == "repository")
                .expect("a menu")
        };
        assert_eq!(menu(&page).full_label(), "Repository: Every repository");
        for n in [1, 2] {
            let pick = PullRequestsInput::ToggleRepository {
                repository_id: repository(n).to_string(),
            };
            send(&mut page, pick);
        }
        assert_eq!(menu(&page).short_value(), "apex +1");
        assert_eq!(menu(&page).full_label(), "Repository: apex, docs");
    }

    #[test]
    fn one_menu_sorts_every_way() {
        let mut page = loaded(Vec::new());
        let menu = |page: &PullRequestsPage| {
            let mut menus = view(page).menus;
            assert!(menus.iter().all(|m| m.id != "order"));
            menus.remove(menus.iter().position(|m| m.id == "sort").expect("a menu"))
        };
        for n in (0..menu(&page).options.len()).rev() {
            let option = menu(&page).options[n].clone();
            let asked = ask(&send(&mut page, option.input));
            assert_eq!(SORTS[n], (option.label.as_str(), asked.sort, asked.order));
            let menu = menu(&page);
            assert_eq!(menu.options.iter().filter(|o| o.selected).count(), 1);
            assert!(menu.options[n].selected);
            assert_eq!(menu.active, n != 0);
        }
    }

    #[test]
    fn a_filter_away_from_the_daemon_narrows_the_kept_list() {
        let mut page = loaded(vec![
            pull(repository(1), 3, "Speed up"),
            pull(repository(2), 4, "Fix typos"),
        ]);
        let only = |n| PullRequestsInput::ToggleRepository {
            repository_id: repository(n).to_string(),
        };
        let narrowed = ask(&send(&mut page, only(2)));
        answer(
            &mut page,
            &narrowed,
            found(vec![pull(repository(2), 4, "Fix typos")]),
        );
        assert_eq!(
            page.saved().map(|s| s.pull_requests.len()),
            Some(2),
            "the default list is the one kept"
        );
        page.set_online(false);
        assert_eq!(names(&page, &repos()), ["docs#4"]);
        assert!(send(&mut page, PullRequestsInput::ClearFilters).is_empty());
        assert_eq!(names(&page, &repos()), ["docs#4", "apex#3"]);
        assert!(view(&page).fetched_label.is_some());
        assert_eq!(page.commands(&repos()).len(), 2);
    }

    #[test]
    fn a_saved_view_restores_its_filter_and_order() {
        let mut page = loaded(vec![
            pull(repository(1), 3, "Speed up"),
            pull(repository(2), 4, "Fix typos"),
        ]);
        page.update(Event::Input(PullRequestsInput::ToggleRepository {
            repository_id: repository(1).to_string(),
        }));
        page.update(Event::Input(PullRequestsInput::SetSort {
            sort: PullRequestSort::Title,
            order: PullRequestSortOrder::Ascending,
        }));
        page.update(Event::Input(PullRequestsInput::StartSave));
        page.update(Event::Input(PullRequestsInput::NameChanged {
            text: "  Apex first ".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestsInput::CommitName));
        let Effect::SavePullRequestView {
            id,
            name,
            filter,
            sort,
            order,
        } = effects[0].clone()
        else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!(
            (id, name.as_str(), sort),
            (None, "Apex first", PullRequestSort::Title)
        );
        let saved = SavedPullRequestView {
            id: PullRequestViewId::new_v7(),
            name,
            filter,
            sort,
            order,
            created_at: ot_client::domain::UnixMillis(1),
            updated_at: ot_client::domain::UnixMillis(1),
        };
        page.update(Event::ViewSaved(Box::new(saved.clone())));
        assert_eq!(page.active_view(), Some(saved.id));

        // A fresh page (the app restarted) gets the view back from the daemon and picks it.
        let mut fresh = loaded(vec![
            pull(repository(1), 3, "Speed up"),
            pull(repository(2), 4, "Fix typos"),
        ]);
        fresh.update(Event::ViewsLoaded(vec![saved.clone()]));
        assert_eq!(names(&fresh, &repos()), ["docs#4", "apex#3"]);
        let picked = ask(&send(
            &mut fresh,
            PullRequestsInput::PickView {
                id: Some(saved.id.to_string()),
            },
        ));
        assert_eq!(
            (&picked.filter, picked.sort, picked.order),
            (&saved.filter, saved.sort, saved.order)
        );
        answer(
            &mut fresh,
            &picked,
            found(vec![pull(repository(1), 3, "Speed up")]),
        );
        assert_eq!(names(&fresh, &repos()), ["apex#3"]);
        assert_eq!(fresh.current().1, PullRequestSort::Title);
        let view = fresh.view(&repos(), &[], 0);
        assert!(view.save.is_none(), "an unchanged view offers no save");
        assert_eq!(view.tabs.len(), 2);
        assert!(view.tabs[1].selected);
    }

    #[test]
    fn views_rename_reorder_and_delete() {
        let mut page = loaded(Vec::new());
        let make = |name: &str| SavedPullRequestView {
            id: PullRequestViewId::new_v7(),
            name: name.to_owned(),
            filter: PullRequestFilter::default(),
            sort: PullRequestSort::Updated,
            order: PullRequestSortOrder::Descending,
            created_at: ot_client::domain::UnixMillis(1),
            updated_at: ot_client::domain::UnixMillis(1),
        };
        let (a, b) = (make("A"), make("B"));
        page.update(Event::ViewsLoaded(vec![a.clone(), b.clone()]));
        let effects = page.update(Event::Input(PullRequestsInput::MoveView {
            id: a.id.to_string(),
            later: true,
        }));
        assert_eq!(
            effects,
            [Effect::ReorderPullRequestViews {
                ids: vec![b.id, a.id]
            }]
        );
        assert_eq!(page.views()[0].id, b.id);
        page.update(Event::Input(PullRequestsInput::StartRename {
            id: a.id.to_string(),
        }));
        page.update(Event::Input(PullRequestsInput::NameChanged {
            text: "Z".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestsInput::CommitName));
        assert!(matches!(
            &effects[0],
            Effect::SavePullRequestView { id: Some(id), name, .. } if *id == a.id && name == "Z"
        ));
        let effects = page.update(Event::Input(PullRequestsInput::DeleteView {
            id: b.id.to_string(),
        }));
        assert_eq!(effects, [Effect::DeletePullRequestView { id: b.id }]);
        page.update(Event::ViewDeleted(b.id));
        assert_eq!(page.views().len(), 1);
    }

    #[test]
    fn rows_name_the_review_checks_and_linked_threads() {
        let repo = repository(1);
        let mut with = pull(repo, 3, "Speed up");
        with.review = Some(PullRequestVerdict::ChangesRequested);
        with.checks = Some(PullRequestChecksState::Passing);
        let page = loaded(vec![with]);
        let chat_id = ChatId::new_v7();
        let threads = [LinkedThread {
            repository_id: repo,
            number: Some(3),
            url: String::new(),
            chat_id,
            title: "Speed it up".to_owned(),
        }];
        let view = page.view(&repos(), &threads, 0);
        let row = &view.rows[0];
        assert_eq!(row.number_label, "#3");
        assert_eq!(row.repository, "apex");
        assert_eq!(
            row.review.as_ref().map(|r| r.label.as_str()),
            Some("Changes requested")
        );
        assert_eq!(
            row.checks.as_ref().map(|r| r.label.as_str()),
            Some("Checks passing")
        );
        assert_eq!(row.threads.len(), 1);
        assert_eq!(row.threads[0].title, "Speed it up");
    }
}
