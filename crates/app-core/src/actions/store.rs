//! The actions the app has loaded: a list per repository it has looked at (the thread's, the
//! selected one, the one being edited), and every checkout, which a run needs.
//!
//! Lists are asked for once per connection and again when the daemon says a repository's actions
//! changed (`Change::ProjectActionsChanged`). An answer to a stale ask is harmless: it is the
//! daemon's whole list at the time.
//!
//! A list holds the user's own actions and then the repository's shared ones (plan 01a2bf50), which
//! otd reads from a file nobody watches: [`Actions::refresh`] asks again whenever they are about to
//! be looked at.

use std::collections::{HashMap, HashSet};

use ot_client::domain::{
    ActionSuggestion, Checkout, CheckoutId, ProjectAction, ProjectActionId, RepositoryId,
};

use super::Event;
use crate::effect::Effect;

/// See the module docs.
#[derive(Debug, Default)]
pub struct Actions {
    lists: HashMap<RepositoryId, Vec<ProjectAction>>,
    /// The last answer of `actions.suggest` per repository; a failed ask leaves none.
    suggestions: HashMap<RepositoryId, Vec<ActionSuggestion>>,
    /// Repositories whose list was asked for on this connection.
    asked: HashSet<RepositoryId>,
    checkouts: Vec<Checkout>,
    checkouts_asked: bool,
    online: bool,
}

impl Actions {
    pub(crate) const fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub(crate) fn update(&mut self, event: &Event) {
        match event {
            Event::Loaded {
                repository_id,
                actions,
            }
            | Event::Written {
                repository_id,
                outcome: Ok(actions),
                ..
            }
            | Event::SharedWritten {
                repository_id,
                outcome: Ok(actions),
                ..
            } => {
                self.lists.insert(*repository_id, actions.clone());
            }
            Event::CheckoutsLoaded(checkouts) => self.checkouts.clone_from(checkouts),
            Event::LoadFailed { repository_id, .. } => {
                // Ask again the next time the list is wanted.
                self.asked.remove(repository_id);
            }
            Event::CheckoutsFailed(_) => self.checkouts_asked = false,
            Event::SuggestionsLoaded {
                repository_id,
                suggestions,
            } => {
                self.suggestions.insert(*repository_id, suggestions.clone());
            }
            Event::SuggestionsFailed { repository_id, .. } => {
                self.suggestions.insert(*repository_id, Vec::new());
            }
            Event::Written { .. }
            | Event::SharedWritten { .. }
            | Event::ConfigLoaded { .. }
            | Event::RunRefused { .. } => {}
        }
    }

    /// The repository's actions in order, its shared ones last and the hidden ones among them;
    /// empty until they are loaded.
    #[must_use]
    pub fn list(&self, repository_id: RepositoryId) -> &[ProjectAction] {
        self.lists.get(&repository_id).map_or(&[], Vec::as_slice)
    }

    /// The user's own actions of the repository.
    pub fn own(&self, repository_id: RepositoryId) -> impl Iterator<Item = &ProjectAction> {
        self.list(repository_id)
            .iter()
            .filter(|a| a.shared.is_none())
    }

    /// What is offered to run: every action but the shared ones the user hid.
    pub fn offered(&self, repository_id: RepositoryId) -> impl Iterator<Item = &ProjectAction> {
        self.list(repository_id)
            .iter()
            .filter(|a| a.shared.as_ref().is_none_or(|shared| !shared.hidden))
    }

    /// The repository's last answered suggestions, every script whether saved or not; none until
    /// one is answered.
    #[must_use]
    pub fn suggestions(&self, repository_id: RepositoryId) -> Option<&[ActionSuggestion]> {
        self.suggestions.get(&repository_id).map(Vec::as_slice)
    }

    /// Whether the repository's list has arrived.
    #[must_use]
    pub fn is_loaded(&self, repository_id: RepositoryId) -> bool {
        self.lists.contains_key(&repository_id)
    }

    /// An action by id, from whichever list holds it.
    #[must_use]
    pub fn action(&self, id: ProjectActionId) -> Option<&ProjectAction> {
        self.lists.values().flatten().find(|a| a.id == id)
    }

    #[must_use]
    pub fn checkouts(&self) -> &[Checkout] {
        &self.checkouts
    }

    #[must_use]
    pub fn checkout(&self, id: CheckoutId) -> Option<&Checkout> {
        self.checkouts.iter().find(|c| c.id == id)
    }

    /// Ask for a repository's list unless it was asked for on this connection.
    pub(crate) fn want(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        if self.online && self.asked.insert(repository_id) {
            vec![Effect::LoadProjectActions { repository_id }]
        } else {
            Vec::new()
        }
    }

    /// Ask for a repository's list again: the file its shared actions are in changes untold.
    pub(crate) fn refresh(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        self.asked.remove(&repository_id);
        self.want(repository_id)
    }

    /// Ask for the checkouts unless they were asked for on this connection.
    pub(crate) fn want_checkouts(&mut self) -> Vec<Effect> {
        if self.online && !self.checkouts_asked {
            self.checkouts_asked = true;
            vec![Effect::LoadActionCheckouts]
        } else {
            Vec::new()
        }
    }

    /// The daemon says a repository's actions changed: read them again if they are in use.
    pub(crate) fn changed(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        if self.online && self.lists.contains_key(&repository_id) {
            self.asked.insert(repository_id);
            vec![Effect::LoadProjectActions { repository_id }]
        } else {
            self.asked.remove(&repository_id);
            Vec::new()
        }
    }

    /// A repository's checkouts changed: read them again.
    pub(crate) fn checkouts_changed(&mut self) -> Vec<Effect> {
        if self.online && self.checkouts_asked {
            vec![Effect::LoadActionCheckouts]
        } else {
            Vec::new()
        }
    }

    /// A new connection: everything held is read again.
    pub(crate) fn reconnect(&mut self) -> Vec<Effect> {
        self.asked.clear();
        // Only what was in use is read again.
        let had_checkouts = std::mem::take(&mut self.checkouts_asked);
        let mut effects = if had_checkouts {
            self.want_checkouts()
        } else {
            Vec::new()
        };
        let known: Vec<RepositoryId> = self.lists.keys().copied().collect();
        for repository_id in known {
            effects.extend(self.want(repository_id));
        }
        effects
    }
}
