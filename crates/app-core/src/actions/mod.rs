//! Project actions (plan 69db36ec): named shell commands saved per repository, run in a terminal
//! in one of its checkouts.
//!
//! - [`store`]: the actions of the repositories the app has looked at, and every checkout.
//! - [`settings`]: the per-repository editor (list, form, order, "12 of 50", suggestions).
//! - [`checkout`]: which checkout a run goes to.
//! - [`rows`]: an action with its run state, for the session drawer, and as a palette command.
//! - [`shortcut`]: a chord as the symbols a menu shows.
//!
//! Terminals are [`crate::terminal`]. The wiring (which repository is "current", what an intent
//! reaches) is in `app/actions.rs`.

pub mod checkout;
pub mod rows;
pub mod settings;
pub mod shortcut;
pub mod store;

use ot_client::domain::{
    ActionShortcut, ActionSuggestion, ProjectAction, ProjectActionId, ProjectActionPatch,
};
use ot_client::domain::{Patch, RepositoryId};

pub use checkout::resolve_checkout;
pub use rows::{ActionRunRowView, ActionRunState};
pub use settings::{
    ActionFormView, ActionSettingsRowView, ActionSuggestionRowView, ActionSuggestionsView,
    ActionsInput, ActionsLabelsView, ActionsSettings, ActionsSettingsView,
};
pub use shortcut::shortcut_hint;
pub use store::Actions;

use crate::client::ClientFailure;

/// One write to a repository's actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionWrite {
    Create {
        name: String,
        command: String,
        shortcut: Option<ActionShortcut>,
    },
    Update {
        id: ProjectActionId,
        patch: ProjectActionPatch,
    },
    Delete(ProjectActionId),
    /// Put the actions in this order.
    Reorder(Vec<ProjectActionId>),
}

impl ActionWrite {
    #[must_use]
    pub const fn kind(&self) -> WriteKind {
        match self {
            Self::Create { .. } => WriteKind::Create,
            Self::Update { .. } => WriteKind::Update,
            Self::Delete(_) => WriteKind::Delete,
            Self::Reorder(_) => WriteKind::Reorder,
        }
    }

    /// An update of `name`, `command` and `shortcut` at once.
    #[must_use]
    pub fn update(
        id: ProjectActionId,
        name: String,
        command: String,
        shortcut: Option<ActionShortcut>,
    ) -> Self {
        Self::Update {
            id,
            patch: ProjectActionPatch {
                name: Some(name),
                command: Some(command),
                shortcut: shortcut.map_or(Patch::Clear, Patch::Set),
            },
        }
    }
}

/// Which kind of write finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteKind {
    Create,
    Update,
    Delete,
    Reorder,
}

/// What can happen to the actions.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `actions.list` answered.
    Loaded {
        repository_id: RepositoryId,
        actions: Vec<ProjectAction>,
    },
    LoadFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    /// `actions.suggest` answered: every script of the repository's `package.json`, saved or not.
    SuggestionsLoaded {
        repository_id: RepositoryId,
        suggestions: Vec<ActionSuggestion>,
    },
    SuggestionsFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    /// `checkout.list` answered.
    CheckoutsLoaded(Vec<ot_client::domain::Checkout>),
    CheckoutsFailed(ClientFailure),
    /// A write finished; on success `outcome` is the repository's list after it.
    Written {
        repository_id: RepositoryId,
        kind: WriteKind,
        outcome: Result<Vec<ProjectAction>, ClientFailure>,
    },
}
