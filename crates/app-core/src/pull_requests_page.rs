//! The Pull requests page (plan 01a2a1b0): the pull requests of every repository in one list, with
//! filter and sort menus, and saved views that keep a filter and an order under a name.
//!
//! The page asks `pullRequests.search` once for every state and narrows the answer itself with the
//! same [`apply_pull_request_filter`] the daemon uses, so a menu pick redraws without a round
//! trip; only opening and refreshing ask again. Saved views live in the daemon
//! (`pullRequests.views` and friends), so they come back after the app or the daemon restarts.
//!
//! The threads linked to a pull request are not asked for: the app joins the chat list's
//! `pull_requests` to the rows ([`LinkedThread`]).

use std::collections::BTreeSet;

use ot_client::domain::{
    ChatId, PullRequestChecksState, PullRequestFilter, PullRequestSearch, PullRequestSearchFailure,
    PullRequestSort, PullRequestSortOrder, PullRequestStateFilter, PullRequestVerdict,
    PullRequestViewId, RepositoryId, RepositoryPullRequest, RepositoryPullRequestState,
    SavedPullRequestView, UnixMillis, apply_pull_request_filter,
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
}

/// What the user can do on the page. A UI sends these through `Intent::PullRequests`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullRequestsInput {
    /// Ask the forges again.
    Refresh,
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
    },
    SetOrder {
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
    /// Ask again (a refresh, or after reconnecting).
    Refresh,
    Input(PullRequestsInput),
    Loaded {
        generation: u64,
        search: Box<PullRequestSearch>,
    },
    LoadFailed {
        generation: u64,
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
    /// `state`, `author`, `reviewer`, `repository`, `checks`, `sort`, `order` or `view`.
    pub id: String,
    pub label: String,
    pub options: Vec<PullRequestMenuOption>,
    /// The menu narrows the list (it is not the default pick).
    pub active: bool,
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

/// The page as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestsView {
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Repositories whose forge could not be read, with why.
    pub failures: Vec<String>,
    /// The default tab, then each saved view in order.
    pub tabs: Vec<UnderlineTabView>,
    /// What picking each tab sends, in the tabs' order.
    pub tab_picks: Vec<PullRequestsInput>,
    pub menus: Vec<PullRequestMenuView>,
    /// Actions on the chosen saved view (rename, move, delete), when one is chosen.
    pub view_menu: Option<PullRequestMenuView>,
    pub query: String,
    pub rows: Vec<PullRequestRowView>,
    pub total: u32,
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

/// The page's state.
#[derive(Clone, Debug, Default)]
pub struct PullRequestsPage {
    pulls: Vec<RepositoryPullRequest>,
    failures: Vec<PullRequestSearchFailure>,
    views: Vec<SavedPullRequestView>,
    filter: PullRequestFilter,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
    active: Option<PullRequestViewId>,
    loaded: bool,
    loading: bool,
    error: Option<String>,
    generation: u64,
    naming: Option<Naming>,
    /// The daemon is away.
    offline: bool,
    fetched_at: Option<UnixMillis>,
    /// The daemon has answered since the app started (the list is not only the saved copy).
    fresh: bool,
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

fn lower(text: &str) -> String {
    text.to_lowercase()
}

fn time_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

const fn sort_label(sort: PullRequestSort) -> &'static str {
    match sort {
        PullRequestSort::Updated => "Recently updated",
        PullRequestSort::Created => "Newest",
        PullRequestSort::Number => "Number",
        PullRequestSort::Title => "Title",
    }
}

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

    /// Show the list the device kept, until the daemon answers.
    pub fn restore(&mut self, saved: Option<SavedList>) {
        if let Some(saved) = saved {
            self.pulls = saved.pull_requests;
            self.failures = saved.failures;
            self.fetched_at = Some(saved.fetched_at);
            self.loaded = true;
        }
    }

    /// The list for the offline cache, once it has been fetched.
    #[must_use]
    pub fn saved(&self) -> Option<SavedList> {
        Some(SavedList {
            pull_requests: self.pulls.clone(),
            failures: self.failures.clone(),
            fetched_at: self.fetched_at?,
        })
    }

    pub const fn set_online(&mut self, online: bool) {
        self.offline = !online;
        if !online {
            self.loading = false;
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        if self.offline {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        vec![
            Effect::LoadPullRequestsPage {
                generation: self.generation,
            },
            Effect::LoadPullRequestViews,
        ]
    }

    /// Whether the page has pull requests to show (loaded at least once).
    #[must_use]
    pub const fn is_loaded(&self) -> bool {
        self.loaded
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
            None => {
                self.filter != default_filter()
                    || self.sort != PullRequestSort::default()
                    || self.order != PullRequestSortOrder::default()
            }
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                if self.fresh || self.loading {
                    Vec::new()
                } else {
                    self.load()
                }
            }
            Event::Refresh | Event::Input(PullRequestsInput::Refresh) => self.load(),
            Event::Input(input) => self.input(input),
            Event::Loaded { generation, search } => {
                if generation == self.generation {
                    self.pulls = search.pull_requests;
                    self.failures = search.failures;
                    self.fetched_at = Some(UnixMillis::now());
                    self.fresh = true;
                    self.loaded = true;
                    self.loading = false;
                    self.error = None;
                }
                Vec::new()
            }
            Event::LoadFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.loading = false;
                    self.error = Some(failure.message);
                }
                Vec::new()
            }
            Event::ViewsLoaded(views) => {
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
                self.error = Some(message);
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
        match input {
            I::Refresh => return self.load(),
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
            I::SetSort { sort } => self.sort = sort,
            I::SetOrder { order } => self.order = order,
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
        Vec::new()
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

    /// The pull requests the filter keeps, in order.
    fn shown(&self) -> Vec<RepositoryPullRequest> {
        apply_pull_request_filter(self.pulls.clone(), &self.filter, self.sort, self.order)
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

        // The people the listing names, so a menu never offers someone no pull request has.
        let people =
            |logins: BTreeSet<String>, chosen: &Option<String>, set: fn(Option<String>) -> I| {
                let mut options = vec![option("Anyone", chosen.is_none(), set(None))];
                options.extend(logins.into_iter().map(|login| {
                    let selected = chosen.as_deref().is_some_and(|c| lower(c) == lower(&login));
                    option(&login, selected, set(Some(login.clone())))
                }));
                options
            };
        let mut authors: BTreeSet<String> =
            self.pulls.iter().filter_map(|p| p.author.clone()).collect();
        authors.extend(self.filter.author.clone());
        let mut reviewers: BTreeSet<String> = self
            .pulls
            .iter()
            .flat_map(|p| p.review_requested.iter().cloned())
            .collect();
        reviewers.extend(self.filter.review_requested.clone());

        let named: Vec<&RepositoryName> = repositories
            .iter()
            .filter(|r| {
                self.pulls.iter().any(|p| p.repository_id == Some(r.id))
                    || self.filter.repository_ids.contains(&r.id)
            })
            .collect();
        let mut repository = vec![option(
            "Every repository",
            self.filter.repository_ids.is_empty(),
            I::ClearRepositories,
        )];
        repository.extend(named.iter().map(|r| {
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

        let sort = [
            PullRequestSort::Updated,
            PullRequestSort::Created,
            PullRequestSort::Number,
            PullRequestSort::Title,
        ]
        .map(|s| option(sort_label(s), self.sort == s, I::SetSort { sort: s }))
        .to_vec();
        let order = vec![
            option(
                "Descending",
                self.order == PullRequestSortOrder::Descending,
                I::SetOrder {
                    order: PullRequestSortOrder::Descending,
                },
            ),
            option(
                "Ascending",
                self.order == PullRequestSortOrder::Ascending,
                I::SetOrder {
                    order: PullRequestSortOrder::Ascending,
                },
            ),
        ];

        let author = people(authors, &self.filter.author, |login| I::SetAuthor { login });
        let reviewer = people(reviewers, &self.filter.review_requested, |login| {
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
                self.sort != PullRequestSort::default(),
            ),
            self.menu(
                "order",
                "Order",
                order,
                self.order != PullRequestSortOrder::default(),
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
            .map(|at| crate::scheduled::relative_time(now_ms, at));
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
        let mut open: Vec<&RepositoryPullRequest> = self
            .pulls
            .iter()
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
        let rows: Vec<PullRequestRowView> = shown
            .iter()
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
        let count_label = match total {
            1 => "1 pull request".to_owned(),
            n => format!("{n} pull requests"),
        };
        let can_clear = self.filter != default_filter()
            || self.sort != PullRequestSort::default()
            || self.order != PullRequestSortOrder::default();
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
        let empty_message =
            if !rows.is_empty() || self.loading && !self.loaded || self.error.is_some() {
                None
            } else if self.loaded && self.pulls.is_empty() {
                Some(if self.failures.is_empty() {
                    "No pull requests: no repository has a forge remote with any.".to_owned()
                } else {
                    "No pull requests could be read. See the repositories named above.".to_owned()
                })
            } else if self.loaded {
                Some("No pull requests match these filters.".to_owned())
            } else {
                None
            };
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
            loaded: self.loaded,
            loading: self.loading,
            error: self.error.clone(),
            failures: self
                .failures
                .iter()
                .map(|f| {
                    let name = repositories
                        .iter()
                        .find(|r| r.id == f.repository_id)
                        .map_or_else(|| f.repository_id.to_string(), |r| r.name.clone());
                    format!("{name}: {}", f.reason)
                })
                .collect(),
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
            fetched_label: self
                .fetched_at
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

    fn loaded(pulls: Vec<RepositoryPullRequest>) -> PullRequestsPage {
        let mut page = PullRequestsPage::new();
        let effects = page.update(Event::Opened);
        assert!(matches!(
            effects[0],
            Effect::LoadPullRequestsPage { generation: 1 }
        ));
        page.update(Event::Loaded {
            generation: 1,
            search: Box::new(PullRequestSearch {
                pull_requests: pulls,
                failures: Vec::new(),
            }),
        });
        page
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
            },
            RepositoryName {
                id: repository(2),
                name: "docs".to_owned(),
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
        assert!(view.offline && view.loaded);
        assert_eq!(view.rows.len(), 2);
        assert_eq!(view.fetched_label.as_deref(), Some("Fetched 2 h ago"));

        // Back online the saved copy is not taken for a fresh one: opening asks again.
        next.set_online(true);
        assert!(matches!(
            next.update(Event::Opened).first(),
            Some(Effect::LoadPullRequestsPage { .. })
        ));
        assert_eq!(PullRequestsPage::new().saved(), None);
    }

    #[test]
    fn filters_narrow_the_list_without_asking_again() {
        let mut page = loaded(vec![
            pull(repository(1), 3, "Speed up"),
            pull(repository(2), 4, "Fix typos"),
        ]);
        let effects = page.update(Event::Input(PullRequestsInput::ToggleRepository {
            repository_id: repository(2).to_string(),
        }));
        assert!(effects.is_empty());
        assert_eq!(names(&page, &repos()), ["docs#4"]);
        page.update(Event::Input(PullRequestsInput::SetChecks {
            checks: Some(PullRequestChecksState::Failing),
        }));
        assert!(names(&page, &repos()).is_empty());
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
        fresh.update(Event::Input(PullRequestsInput::PickView {
            id: Some(saved.id.to_string()),
        }));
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
