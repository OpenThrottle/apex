//! Search: a query box with debounce, results from `search.query` grouped by source, and the
//! lexical-fallback banner.

use std::time::Duration;

use ot_client::domain::{PlanId, SearchMode, SearchResults, SearchSource, TaskId};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::model_fetch::ModelDownloadView;

/// How long typing must pause before the query is sent.
pub const DEBOUNCE: Duration = Duration::from_millis(250);

/// The banner for a keyword-only answer, with the daemon's reason when it gave one.
pub(crate) fn lexical_notice(reason: Option<&str>) -> String {
    match reason {
        Some(reason) => format!("Showing keyword matches only: {reason}"),
        None => "Showing keyword matches only".to_owned(),
    }
}

/// What a hit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Plan,
    Task,
    Note,
    Chat,
    /// A project's context item.
    Context,
}

impl SourceKind {
    /// Groups are shown in this order.
    const ORDER: [Self; 5] = [
        Self::Plan,
        Self::Task,
        Self::Note,
        Self::Chat,
        Self::Context,
    ];

    const fn of(source: SearchSource) -> Self {
        match source {
            SearchSource::Plan => Self::Plan,
            SearchSource::Task => Self::Task,
            SearchSource::Note => Self::Note,
            SearchSource::Chat => Self::Chat,
            SearchSource::Context => Self::Context,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Plan => "Plans",
            Self::Task => "Tasks",
            Self::Note => "Notes",
            Self::Chat => "Chats",
            Self::Context => "Project context",
        }
    }

    const fn singular(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Task => "Task",
            Self::Note => "Note",
            Self::Chat => "Chat",
            Self::Context => "Context",
        }
    }
}

/// What can happen to the search screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The text in the query box changed.
    QueryChanged(String),
    /// The debounce timer for `token` fired.
    DebounceElapsed { token: u64 },
    /// The user pressed return: search now.
    Submit,
    /// Search again (after reconnecting).
    Refresh,
    Results {
        query: String,
        results: SearchResults,
    },
    Failed {
        query: String,
        failure: ClientFailure,
    },
}

/// One hit, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHitView {
    pub source: SourceKind,
    /// "Plan", "Task", "Note", "Chat" or "Context": the tag to show on the hit.
    pub source_label: String,
    pub id: String,
    pub title: String,
    pub snippet: String,
    /// The plan to open (`Intent::OpenPlan`): the plan itself, or a task's plan. The others have
    /// none.
    pub plan_id: Option<String>,
    pub task_id: Option<String>,
    /// The chat to open (`Intent::OpenChat`), for a chat hit.
    pub chat_id: Option<String>,
    /// The project to open (`Intent::OpenProject`), for a context item hit.
    pub project_id: Option<String>,
    pub can_open: bool,
}

/// The hits of one source.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchGroupView {
    pub source: SourceKind,
    /// "Plans", "Tasks", "Notes", "Chats" or "Project context".
    pub label: String,
    /// Best first.
    pub hits: Vec<SearchHitView>,
}

/// The search screen, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchView {
    /// The text the query box holds.
    pub query: String,
    pub searching: bool,
    pub can_search: bool,
    /// Why searching is unavailable (offline).
    pub offline_reason: Option<String>,
    /// Non-empty groups in the order plans, tasks, notes, chats, project context.
    pub groups: Vec<SearchGroupView>,
    pub hit_count: u32,
    /// Set when the answer was full-text only (the embedding model is not available): the
    /// banner to show above the results.
    pub lexical_notice: Option<String>,
    /// With `lexical_notice`, when the model is missing: its download (see [`crate::model_fetch`]).
    /// The app fills it in.
    pub model_download: Option<ModelDownloadView>,
    /// What to show instead of results: a prompt, "no results".
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// Results are from before the daemon became unreachable.
    pub stale: bool,
}

#[derive(Debug)]
pub struct SearchScreen {
    query: String,
    /// Bumped on every change, so only the newest debounce fires.
    token: u64,
    searching: bool,
    answer: Option<(String, SearchResults)>,
    error: Option<String>,
    online: bool,
    debounce: Duration,
}

impl SearchScreen {
    #[must_use]
    pub fn new(debounce: Duration) -> Self {
        Self {
            query: String::new(),
            token: 0,
            searching: false,
            answer: None,
            error: None,
            online: false,
            debounce,
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.searching = false;
        }
    }

    /// How the last answer was produced, for settings.
    pub(crate) fn last_mode(&self) -> Option<(SearchMode, Option<String>)> {
        self.answer
            .as_ref()
            .map(|(_, r)| (r.mode, r.reason.clone()))
    }

    /// The title of a plan (or, with `task_id`, a task) among the last answer's hits.
    pub(crate) fn hit_title(&self, plan_id: PlanId, task_id: Option<TaskId>) -> Option<&str> {
        let (_, results) = self.answer.as_ref()?;
        results
            .hits
            .iter()
            .find(|h| match task_id {
                Some(task_id) => h.task_id == Some(task_id),
                None => h.source == SearchSource::Plan && h.plan_id == Some(plan_id),
            })
            .map(|h| h.title.as_str())
    }

    fn trimmed(&self) -> &str {
        self.query.trim()
    }

    fn search_now(&mut self) -> Vec<Effect> {
        if self.trimmed().is_empty() || !self.online {
            return Vec::new();
        }
        self.searching = true;
        self.error = None;
        vec![Effect::Search {
            query: self.trimmed().to_owned(),
        }]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::QueryChanged(query) => {
                if query == self.query {
                    return Vec::new();
                }
                self.query = query;
                self.token += 1;
                if self.trimmed().is_empty() {
                    self.answer = None;
                    self.searching = false;
                    self.error = None;
                    return Vec::new();
                }
                vec![Effect::Debounce {
                    token: self.token,
                    delay: self.debounce,
                }]
            }
            Event::DebounceElapsed { token } if token == self.token => self.search_now(),
            Event::Submit => {
                // Supersedes a pending debounce.
                self.token += 1;
                self.search_now()
            }
            Event::Refresh => self.search_now(),
            Event::Results { query, results } if query == self.trimmed() => {
                self.searching = false;
                self.error = None;
                self.answer = Some((query, results));
                Vec::new()
            }
            Event::Failed { query, failure } if query == self.trimmed() => {
                self.searching = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::DebounceElapsed { .. } | Event::Results { .. } | Event::Failed { .. } => {
                Vec::new()
            }
        }
    }

    #[must_use]
    pub fn view(&self) -> SearchView {
        let results = self.answer.as_ref().map(|(_, r)| r);
        let groups: Vec<SearchGroupView> = SourceKind::ORDER
            .into_iter()
            .filter_map(|kind| {
                let hits: Vec<SearchHitView> = results?
                    .hits
                    .iter()
                    .filter(|h| SourceKind::of(h.source) == kind)
                    .map(|h| SearchHitView {
                        source: kind,
                        source_label: kind.singular().to_owned(),
                        id: h.id.clone(),
                        title: h.title.clone(),
                        snippet: h.snippet.clone(),
                        plan_id: h.plan_id.map(|id| id.to_string()),
                        task_id: h.task_id.map(|id| id.to_string()),
                        chat_id: (h.source == SearchSource::Chat).then(|| h.id.clone()),
                        project_id: h.project_id.map(|id| id.to_string()),
                        can_open: h.plan_id.is_some()
                            || h.project_id.is_some()
                            || h.source == SearchSource::Chat,
                    })
                    .collect();
                (!hits.is_empty()).then(|| SearchGroupView {
                    source: kind,
                    label: kind.label().to_owned(),
                    hits,
                })
            })
            .collect();
        let hit_count = groups.iter().map(|g| g.hits.len() as u32).sum();
        let lexical_notice = results
            .filter(|r| r.mode == SearchMode::Lexical)
            .map(|r| lexical_notice(r.reason.as_deref()));
        let empty_message = if self.trimmed().is_empty() {
            Some("Search plans, tasks, notes, chats and project context".to_owned())
        } else if results.is_some() && hit_count == 0 {
            Some(format!("No results for “{}”", self.trimmed()))
        } else {
            None
        };
        SearchView {
            query: self.query.clone(),
            searching: self.searching,
            can_search: self.online,
            offline_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            groups,
            hit_count,
            lexical_notice,
            model_download: None,
            empty_message,
            banner_tone: if self.error.is_some() {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: self.error.clone(),
            stale: !self.online && results.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{PlanId, ProjectId, SearchHit, TaskId};

    use super::*;

    fn hit(source: SearchSource, title: &str, plan_id: Option<PlanId>) -> SearchHit {
        SearchHit {
            source,
            id: title.to_owned(),
            plan_id,
            task_id: (source == SearchSource::Task).then(TaskId::new_v7),
            project_id: (source == SearchSource::Context).then(ProjectId::new_v7),
            title: title.to_owned(),
            snippet: format!("…{title}…"),
            score: 0.1,
            similarity: None,
            text_rank: Some(1),
            vector_rank: None,
        }
    }

    fn results(mode: SearchMode, hits: Vec<SearchHit>) -> SearchResults {
        SearchResults {
            mode,
            reason: (mode == SearchMode::Lexical)
                .then(|| "the embedding model is loading".to_owned()),
            model_loading: false,
            hits,
        }
    }

    fn online() -> SearchScreen {
        let mut screen = SearchScreen::new(DEBOUNCE);
        screen.set_online(true);
        screen
    }

    #[test]
    fn typing_debounces_and_only_the_newest_pause_searches() {
        let mut screen = online();
        let Some(Effect::Debounce {
            token: first,
            delay,
        }) = screen.update(Event::QueryChanged("sp".to_owned())).pop()
        else {
            panic!("a debounce");
        };
        assert_eq!(delay, DEBOUNCE);
        let Some(Effect::Debounce { token: second, .. }) =
            screen.update(Event::QueryChanged("spike".to_owned())).pop()
        else {
            panic!("a debounce");
        };
        assert_eq!(screen.update(Event::DebounceElapsed { token: first }), []);
        assert_eq!(
            screen.update(Event::DebounceElapsed { token: second }),
            [Effect::Search {
                query: "spike".to_owned()
            }]
        );
        assert!(screen.view().searching);
    }

    #[test]
    fn a_blank_query_clears_and_never_searches() {
        let mut screen = online();
        screen.update(Event::QueryChanged("spike".to_owned()));
        screen.update(Event::Results {
            query: "spike".to_owned(),
            results: results(
                SearchMode::Hybrid,
                vec![hit(SearchSource::Plan, "Spikes", Some(PlanId::new_v7()))],
            ),
        });
        assert_eq!(screen.update(Event::QueryChanged("  ".to_owned())), []);
        let view = screen.view();
        assert!(view.groups.is_empty());
        assert_eq!(
            view.empty_message.as_deref(),
            Some("Search plans, tasks, notes, chats and project context")
        );
        assert_eq!(screen.update(Event::Submit), []);
    }

    #[test]
    fn results_group_by_source_in_a_fixed_order() {
        let mut screen = online();
        screen.update(Event::QueryChanged("spike".to_owned()));
        let plan_id = PlanId::new_v7();
        screen.update(Event::Results {
            query: "spike".to_owned(),
            results: results(
                SearchMode::Hybrid,
                vec![
                    hit(SearchSource::Context, "a spec", None),
                    hit(SearchSource::Note, "a note", None),
                    hit(SearchSource::Task, "a task", Some(plan_id)),
                    hit(SearchSource::Plan, "a plan", Some(plan_id)),
                    hit(SearchSource::Task, "another task", Some(plan_id)),
                ],
            ),
        });
        let view = screen.view();
        let groups: Vec<_> = view
            .groups
            .iter()
            .map(|g| (g.label.as_str(), g.hits.len()))
            .collect();
        assert_eq!(
            groups,
            [
                ("Plans", 1),
                ("Tasks", 2),
                ("Notes", 1),
                ("Project context", 1)
            ]
        );
        assert_eq!(view.hit_count, 5);
        assert_eq!(
            view.groups[1].hits[0].title, "a task",
            "best first within a group"
        );
        assert_eq!(view.groups[1].hits[0].source_label, "Task");
        assert!(view.groups[1].hits[0].can_open);
        assert!(
            !view.groups[2].hits[0].can_open,
            "a note has no plan to open"
        );
        let spec = &view.groups[3].hits[0];
        assert!(
            spec.can_open && spec.project_id.is_some(),
            "a context item opens its project"
        );
        assert_eq!(view.lexical_notice, None);
    }

    #[test]
    fn a_lexical_answer_carries_the_fallback_notice() {
        let mut screen = online();
        screen.update(Event::QueryChanged("spike".to_owned()));
        screen.update(Event::Results {
            query: "spike".to_owned(),
            results: results(SearchMode::Lexical, Vec::new()),
        });
        let view = screen.view();
        assert_eq!(
            view.lexical_notice.as_deref(),
            Some("Showing keyword matches only: the embedding model is loading")
        );
        assert_eq!(
            view.empty_message.as_deref(),
            Some("No results for “spike”")
        );
        assert_eq!(
            screen.last_mode(),
            Some((
                SearchMode::Lexical,
                Some("the embedding model is loading".to_owned())
            ))
        );
    }

    #[test]
    fn a_late_answer_to_an_old_query_is_ignored() {
        let mut screen = online();
        screen.update(Event::QueryChanged("spike".to_owned()));
        screen.update(Event::QueryChanged("spikes".to_owned()));
        screen.update(Event::Results {
            query: "spike".to_owned(),
            results: results(
                SearchMode::Hybrid,
                vec![hit(SearchSource::Plan, "old", None)],
            ),
        });
        assert!(screen.view().groups.is_empty());
    }

    #[test]
    fn submit_searches_at_once_and_supersedes_the_debounce() {
        let mut screen = online();
        let Some(Effect::Debounce { token, .. }) =
            screen.update(Event::QueryChanged("spike".to_owned())).pop()
        else {
            panic!("a debounce");
        };
        assert_eq!(
            screen.update(Event::Submit),
            [Effect::Search {
                query: "spike".to_owned()
            }]
        );
        assert_eq!(screen.update(Event::DebounceElapsed { token }), []);
    }

    #[test]
    fn offline_keeps_results_but_cannot_search() {
        let mut screen = online();
        screen.update(Event::QueryChanged("spike".to_owned()));
        screen.update(Event::Results {
            query: "spike".to_owned(),
            results: results(
                SearchMode::Hybrid,
                vec![hit(SearchSource::Plan, "Spikes", None)],
            ),
        });
        screen.set_online(false);
        let view = screen.view();
        assert!(view.stale && !view.can_search);
        assert_eq!(view.offline_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(view.hit_count, 1);
        assert_eq!(screen.update(Event::Submit), []);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::Refresh),
            [Effect::Search {
                query: "spike".to_owned()
            }]
        );
    }
}
