//! The environments one window shows together (plan 01a2a1cb, R12): this app's own daemon (the
//! primary source) and each linked environment it holds a token for (R3, [`crate::environments`]).
//! The driver keeps one connection per environment, each with its own connector and its own R8
//! state, and reports here what each says; this model holds the threads each one listed, whether
//! it is reachable and why not, and which environment the sidebar's switcher filters to.
//!
//! A thread's id is the daemon's own (a UUIDv7, unique across machines), so nothing is renamed on
//! the wire or here: the driver keeps a table of which environment listed each thread and sends
//! every call for it there.

use ot_client::domain::{ChatId, ChatListItem};

use crate::environment_prefs::EnvironmentPrefs;

/// Whether an environment answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// The first connection is being made.
    Connecting,
    Online,
    /// It does not answer, and the first failing stage in plain words (R8).
    Offline(String),
}

/// What an environment's connection reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The connection came up, or went away.
    State { id: String, state: State },
    /// The threads that need the user or are working there, as the environment last listed them.
    Threads {
        id: String,
        items: Vec<ChatListItem>,
    },
    /// The switcher's choice: one environment, or every one.
    Filter(Option<String>),
}

#[derive(Debug)]
struct Linked {
    id: String,
    name: String,
    state: State,
    rows: Vec<ChatListItem>,
}

/// The environments of one window.
#[derive(Debug, Default)]
pub struct EnvironmentSet {
    /// This app's own daemon's id (`AppConfig::daemon_key`).
    primary: String,
    linked: Vec<Linked>,
    filter: Option<String>,
}

/// One choice in the sidebar's environment switcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentChoiceView {
    pub id: String,
    pub name: String,
    /// "This computer", "Connected", "Connecting…" or why it does not answer.
    pub status: String,
    pub online: bool,
    pub favorite: bool,
    pub selected: bool,
    /// How many threads of it the sidebar lists.
    pub threads: u32,
}

/// The switcher: every environment, favorites first, and an All choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentSwitcherView {
    pub all_selected: bool,
    pub choices: Vec<EnvironmentChoiceView>,
}

/// A linked environment's thread as the sidebar lists it.
pub(crate) struct Listed<'a> {
    pub item: &'a ChatListItem,
    pub environment: &'a str,
    /// Why the environment is not answering: the thread is drawn greyed out.
    pub offline: Option<&'a str>,
}

impl EnvironmentSet {
    /// `primary` is this app's own daemon's id; `linked` are `(id, name)` of each other one.
    #[must_use]
    pub fn new(primary: String, linked: Vec<(String, String)>) -> Self {
        Self {
            primary,
            linked: linked
                .into_iter()
                .map(|(id, name)| Linked {
                    id,
                    name,
                    state: State::Connecting,
                    rows: Vec::new(),
                })
                .collect(),
            filter: None,
        }
    }

    /// Only this app's own daemon: no switcher is drawn.
    #[must_use]
    pub fn is_single(&self) -> bool {
        self.linked.is_empty()
    }

    pub fn update(&mut self, event: Event) {
        match event {
            Event::State { id, state } => {
                if let Some(env) = self.linked.iter_mut().find(|env| env.id == id) {
                    env.state = state;
                }
            }
            Event::Threads { id, items } => {
                if let Some(env) = self.linked.iter_mut().find(|env| env.id == id) {
                    env.rows = items;
                }
            }
            Event::Filter(filter) => {
                self.filter = filter.filter(|id| {
                    *id == self.primary || self.linked.iter().any(|env| env.id == *id)
                });
            }
        }
    }

    /// Whether the sidebar lists this app's own daemon's threads.
    #[must_use]
    pub fn shows_primary(&self) -> bool {
        self.filter.as_ref().is_none_or(|id| *id == self.primary)
    }

    /// The linked environments' threads the sidebar lists, under the switcher's choice.
    pub(crate) fn listed(&self) -> Vec<Listed<'_>> {
        self.linked
            .iter()
            .filter(|env| self.filter.as_ref().is_none_or(|id| *id == env.id))
            .flat_map(|env| {
                let offline = match &env.state {
                    State::Offline(reason) => Some(reason.as_str()),
                    State::Connecting | State::Online => None,
                };
                env.rows.iter().map(move |item| Listed {
                    item,
                    environment: &env.name,
                    offline,
                })
            })
            .collect()
    }

    /// The id of the linked environment named `name` that answers, for a link that named a
    /// machine: its thread opens in place.
    #[must_use]
    pub fn online_named(&self, name: &str) -> Option<&str> {
        self.linked
            .iter()
            .find(|env| env.state == State::Online && env.name.eq_ignore_ascii_case(name))
            .map(|env| env.id.as_str())
    }

    /// Every linked environment as `(id, name)`.
    #[must_use]
    pub fn linked_names(&self) -> Vec<(String, String)> {
        self.linked
            .iter()
            .map(|env| (env.id.clone(), env.name.clone()))
            .collect()
    }

    /// Whether the linked environment `id` answers, and how many turns are running there (of the
    /// threads it listed); offline and unknown ones are `(false, 0)`.
    #[must_use]
    pub fn load_of(&self, id: &str) -> (bool, u32) {
        self.linked
            .iter()
            .find(|env| env.id == id)
            .map_or((false, 0), |env| {
                let running = env.rows.iter().filter(|row| row.running).count();
                (
                    env.state == State::Online,
                    u32::try_from(running).unwrap_or(u32::MAX),
                )
            })
    }

    /// `(id, name, why it does not answer)` of each linked environment.
    pub(crate) fn linked_status(&self) -> Vec<(&str, &str, Option<String>)> {
        self.linked
            .iter()
            .map(|env| {
                let offline = match &env.state {
                    State::Online => None,
                    State::Connecting => Some("Connecting…".to_owned()),
                    State::Offline(reason) => Some(reason.clone()),
                };
                (env.id.as_str(), env.name.as_str(), offline)
            })
            .collect()
    }

    /// The thread's environment, when a linked one listed it.
    #[must_use]
    pub fn environment_of(&self, chat: ChatId) -> Option<&str> {
        self.linked
            .iter()
            .find(|env| env.rows.iter().any(|row| row.chat.id == chat))
            .map(|env| env.name.as_str())
    }

    /// The switcher, or `None` for an app with only its own daemon. `primary_name` is that
    /// daemon's name; favorites come first, each group in the order held (this computer first).
    #[must_use]
    pub fn switcher(
        &self,
        primary_name: &str,
        primary_threads: usize,
        favorites: &EnvironmentPrefs,
    ) -> Option<EnvironmentSwitcherView> {
        if self.is_single() {
            return None;
        }
        let mut choices = vec![EnvironmentChoiceView {
            id: self.primary.clone(),
            name: primary_name.to_owned(),
            status: "This computer".to_owned(),
            online: true,
            favorite: favorites.is_favorite(&self.primary),
            selected: self.filter.as_ref() == Some(&self.primary),
            threads: u32::try_from(primary_threads).unwrap_or(u32::MAX),
        }];
        for env in &self.linked {
            let (status, online) = match &env.state {
                State::Connecting => ("Connecting…".to_owned(), false),
                State::Online => ("Connected".to_owned(), true),
                State::Offline(reason) => (reason.clone(), false),
            };
            choices.push(EnvironmentChoiceView {
                id: env.id.clone(),
                name: env.name.clone(),
                status,
                online,
                favorite: favorites.is_favorite(&env.id),
                selected: self.filter.as_ref() == Some(&env.id),
                threads: u32::try_from(env.rows.len()).unwrap_or(u32::MAX),
            });
        }
        // A stable sort keeps each group's order.
        choices.sort_by_key(|choice| !choice.favorite);
        Some(EnvironmentSwitcherView {
            all_selected: self.filter.is_none(),
            choices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> EnvironmentSet {
        EnvironmentSet::new(
            "socket:/a".to_owned(),
            vec![
                ("remote:studio".to_owned(), "Studio".to_owned()),
                ("remote:attic".to_owned(), "Attic".to_owned()),
            ],
        )
    }

    #[test]
    fn an_app_with_only_its_own_daemon_has_no_switcher() {
        let set = EnvironmentSet::new("socket:/a".to_owned(), Vec::new());
        assert_eq!(set.switcher("Mac", 0, &EnvironmentPrefs::default()), None);
    }

    #[test]
    fn favorites_come_first_and_offline_says_why() {
        let mut set = set();
        set.update(Event::State {
            id: "remote:studio".to_owned(),
            state: State::Online,
        });
        set.update(Event::State {
            id: "remote:attic".to_owned(),
            state: State::Offline("Nothing answered at the address.".to_owned()),
        });
        let mut prefs = EnvironmentPrefs::default();
        prefs.toggle("remote:attic");
        let view = set.switcher("Mac", 2, &prefs).expect("a switcher");
        let names: Vec<_> = view.choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Attic", "Mac", "Studio"]);
        assert!(view.all_selected);
        assert_eq!(view.choices[0].status, "Nothing answered at the address.");
        assert!(!view.choices[0].online);
        assert!(view.choices[0].favorite);
        assert!(view.choices[2].online);
    }

    #[test]
    fn an_environment_reports_whether_it_answers_and_nothing_running_when_it_does_not() {
        let mut set = set();
        assert_eq!(set.load_of("remote:studio"), (false, 0));
        set.update(Event::State {
            id: "remote:studio".to_owned(),
            state: State::Online,
        });
        assert_eq!(set.load_of("remote:studio"), (true, 0));
        assert_eq!(set.load_of("remote:nobody"), (false, 0));
    }

    #[test]
    fn the_filter_picks_one_environment_and_ignores_an_unknown_one() {
        let mut set = set();
        set.update(Event::Filter(Some("remote:studio".to_owned())));
        assert!(!set.shows_primary());
        set.update(Event::Filter(Some("remote:nowhere".to_owned())));
        assert!(set.shows_primary());
        set.update(Event::Filter(Some("socket:/a".to_owned())));
        assert!(set.shows_primary());
        assert!(set.listed().is_empty());
    }
}
