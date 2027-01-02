//! The app's wiring of the Pull requests page (plan 01a2a1b0): what the page needs from the rest of
//! the app to draw its rows. The model is [`crate::pull_requests_page`].

use ot_client::RunSubjectName;
use ot_client::domain::{RepositoryId, pull_request_url_number};

use super::{App, Route};
use crate::automation_runs::AutomationRunsSubject;
use crate::effect::Effect;
use crate::pull_request_detail::PullRequestDetailView;
use crate::pull_requests_page::{LinkedThread, PullRequestsView, RepositoryName};

impl App {
    /// Give the page an event, with the device's choice about credits in a merge message.
    pub(super) fn pull_request_event(
        &mut self,
        event: crate::pull_request_detail::Event,
    ) -> Vec<Effect> {
        self.pull_request
            .set_keep_credits(self.composer.keep_agent_credits());
        // A revert that opened its pull request takes the window to that page.
        let opened = match &event {
            crate::pull_request_detail::Event::Reverted {
                repository_id,
                outcome: Ok(made),
            } => Some((*repository_id, made.number)),
            _ => None,
        };
        let mut effects = self.pull_request.update(event);
        if let Some((repository_id, number)) = opened {
            effects.extend(self.open_pull_request(&repository_id.to_string(), number));
        }
        effects
    }

    /// The page as drawn: rows name their repository from the catalog, and each shows the threads
    /// whose pull request it is, from the chat list.
    pub(super) fn pull_requests_view(&self) -> PullRequestsView {
        let repositories = self.pull_request_repository_names();
        let threads: Vec<LinkedThread> = self
            .chat_list
            .rows()
            .iter()
            .filter(|row| row.chat.archived_at.is_none())
            .flat_map(|row| {
                row.chat.pull_requests.iter().map(|pr| LinkedThread {
                    repository_id: pr.repository_id,
                    number: pr.number.and_then(|n| u64::try_from(n).ok()),
                    url: pr.url.clone(),
                    chat_id: row.chat.id,
                    title: row.chat.title.clone(),
                })
            })
            .collect();
        self.pull_requests
            .view(&repositories, &threads, self.config.clock.now_ms())
    }
}

impl App {
    /// A pull request's page over the Pull requests list, in the active window tab.
    pub(super) fn open_pull_request(&mut self, repository_id: &str, number: u64) -> Vec<Effect> {
        let Ok(repository_id) = repository_id.parse::<RepositoryId>() else {
            return Vec::new();
        };
        let route = Route::PullRequest {
            repository_id,
            number,
        };
        if self.tab.stack.last() == Some(&route) {
            return Vec::new();
        }
        self.tab.stack = vec![Route::PullRequests, route];
        self.enter()
    }

    /// The repositories' names, for the page and the palette's pull request rows.
    pub(super) fn pull_request_repository_names(&self) -> Vec<RepositoryName> {
        self.catalog
            .repositories()
            .iter()
            .filter(|r| r.archived_at.is_none())
            .map(|r| RepositoryName {
                id: r.id,
                name: r.name.clone(),
                remote: r.remote_url.is_some(),
            })
            .collect()
    }

    /// The registered repository whose remote holds the pull request at `url`, and its number.
    pub(super) fn pull_request_of_url(&self, url: &str) -> Option<(RepositoryId, u64)> {
        let lower = url.to_lowercase();
        let repository = self
            .catalog
            .repositories()
            .iter()
            .filter(|r| r.archived_at.is_none())
            .filter(|r| {
                r.remote_url
                    .as_ref()
                    .is_some_and(|remote| lower.starts_with(&format!("{}/", remote.to_lowercase())))
            })
            .max_by_key(|r| r.remote_url.as_ref().map_or(0, String::len));
        // A remote that changed hands (a fork, a rename) still names the repository in the
        // address: take it when exactly one registered repository does.
        let by_name = || {
            let mut named = self.catalog.repositories().iter().filter(|r| {
                r.archived_at.is_none() && lower.contains(&format!("/{}/", r.name.to_lowercase()))
            });
            match (named.next(), named.next()) {
                (Some(only), None) => Some(only),
                _ => None,
            }
        };
        repository
            .or_else(by_name)
            .zip(pull_request_url_number(url))
            .map(|(repository, number)| (repository.id, number))
    }

    /// A pull request by its address: the repository whose remote holds it, else the browser.
    pub(super) fn open_pull_request_url(&mut self, url: String) -> Vec<Effect> {
        match self.pull_request_of_url(&url) {
            Some((repository_id, number)) => {
                self.open_pull_request(&repository_id.to_string(), number)
            }
            None => self.intent(crate::Intent::OpenUrl { url }),
        }
    }

    /// The page of one pull request as drawn: the repository's name from the catalog, and the
    /// device's diff options for the Files tab.
    pub(super) fn pull_request_view(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> PullRequestDetailView {
        let name = self
            .catalog
            .repository(repository_id)
            .map_or_else(String::new, |r| r.name.clone());
        // There is one page: a split's other pane may be on another pull request.
        let elsewhere = (self.pull_request.target() != Some((repository_id, number)))
            .then(|| self.pull_request.elsewhere(repository_id, number));
        let mut view = elsewhere.as_ref().unwrap_or(&self.pull_request).view(
            &name,
            self.config.clock.now_ms(),
            self.composer.diff_options(),
        );
        view.automation_runs = self.runs_about_view(
            &RunSubjectName::PullRequest {
                repository_id,
                number,
            },
            AutomationRunsSubject::PullRequest {
                repository_id: repository_id.to_string(),
                number,
                label: format!("#{number} {}", view.title).trim_end().to_owned(),
            },
        );
        view
    }
}

#[cfg(test)]
mod link_tests {
    use ot_client::domain::{OpenedLinkTarget, Repository, RepositoryId, UnixMillis};

    use crate::app::{App, AppConfig, Event, Intent, Route};
    use crate::catalog;
    use crate::connection::ConnectionEvent;
    use crate::effect::Effect;

    const KNOWN: &str = "https://github.com/OpenThrottle/apex/pull/245";
    const UNKNOWN: &str = "https://github.com/rust-lang/rust/pull/1";

    fn app() -> (App, RepositoryId) {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        let id = RepositoryId::new_v7();
        let apex = Repository {
            id,
            name: "apex".to_owned(),
            remote_url: Some("https://github.com/OpenThrottle/apex".to_owned()),
            default_branch: Some("main".to_owned()),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        };
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![apex],
        }));
        (app, id)
    }

    fn on_pr_page(app: &App, id: RepositoryId, number: u64) -> bool {
        app.tab.stack.last()
            == Some(&Route::PullRequest {
                repository_id: id,
                number,
            })
    }

    fn opens_a_tab(effects: &[Effect]) -> bool {
        effects.iter().any(|e| {
            matches!(
                e,
                Effect::CreateBrowserPage { url: Some(url) } | Effect::OpenUrl { url }
                    if url == UNKNOWN
            )
        })
    }

    #[test]
    fn the_toolbar_refresh_reaches_the_forges_and_reconnecting_does_not() {
        let (mut app, _) = app();
        app.update(Event::Intent(Intent::OpenTab {
            tab: crate::app::Tab::PullRequests,
        }));
        let refreshes = |effects: Vec<Effect>| -> Vec<bool> {
            effects
                .into_iter()
                .filter_map(|effect| match effect {
                    Effect::LoadPullRequestsPage(ask) => Some(ask.refresh),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            refreshes(app.update(Event::Intent(Intent::Refresh))),
            [true]
        );
        assert_eq!(refreshes(app.update(Event::StatusSubscribed)), [false]);
    }

    #[test]
    fn a_pull_request_tab_kept_over_a_restart_is_read_once_connected() {
        let (mut app, id) = app();
        app.open_pull_request(&id.to_string(), 245);
        let config = AppConfig {
            window_tabs: Some(app.saved_tabs()),
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        assert!(on_pr_page(&app, id, 245), "{:?}", app.tab.stack);
        let effects = app.update(Event::Connection(ConnectionEvent::Connected));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadPullRequestDetail { number: 245, .. })),
            "{effects:?}"
        );
    }

    #[test]
    fn a_pr_link_of_a_known_repository_clicked_in_the_app_opens_the_pr_page() {
        let (mut app, id) = app();
        app.update(Event::Intent(Intent::OpenLink {
            url: KNOWN.to_owned(),
        }));
        assert!(on_pr_page(&app, id, 245), "{:?}", app.tab.stack);
    }

    #[test]
    fn a_pr_link_of_an_unknown_repository_clicked_in_the_app_still_opens_a_tab() {
        let (mut app, id) = app();
        let before = app.tab.stack.clone();
        let effects = app.open_link(UNKNOWN);
        assert_eq!(app.tab.stack, before);
        assert!(!on_pr_page(&app, id, 1));
        assert!(opens_a_tab(&effects), "{effects:?}");
    }

    #[test]
    fn a_pr_link_of_a_known_repository_macos_opens_opens_the_pr_page() {
        let (mut app, id) = app();
        let effects = app.route_opened_link(KNOWN.to_owned(), OpenedLinkTarget::default());
        assert!(on_pr_page(&app, id, 245), "{:?}", app.tab.stack);
        assert!(
            effects
                .iter()
                .all(|e| !matches!(e, Effect::CreateBrowserPage { .. })),
            "{effects:?}"
        );
    }

    #[test]
    fn a_pr_link_of_an_unknown_repository_macos_opens_still_opens_a_browser_page() {
        let (mut app, id) = app();
        let before = app.tab.stack.clone();
        let effects = app.route_opened_link(UNKNOWN.to_owned(), OpenedLinkTarget::default());
        assert_eq!(app.tab.stack, before);
        assert!(!on_pr_page(&app, id, 1));
        assert!(opens_a_tab(&effects), "{effects:?}");
    }
}
