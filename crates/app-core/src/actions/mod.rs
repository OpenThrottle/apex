//! Project actions (plan 69db36ec): named shell commands saved per repository, run in a terminal
//! in one of its checkouts.
//!
//! - [`store`]: the actions of the repositories the app has looked at, and every checkout.
//! - [`settings`]: the per-repository editor (list, form, order, "12 of 50", suggestions).
//! - [`checkout`]: which checkout a run goes to.
//! - [`rows`]: an action with its run state, for the session drawer, and as a palette command.
//! - [`shared`]: the repository's shared actions, from its `.openthrottle/project.json` (plan
//!   01a2bf50): the question before one runs, and the block of the repository's page.
//! - [`shortcut`]: a chord as the symbols a menu shows.
//!
//! Terminals are [`crate::terminal`]. The wiring (which repository is "current", what an intent
//! reaches) is in `app/actions.rs`.

pub mod checkout;
pub mod rows;
pub mod settings;
pub mod shared;
pub mod shortcut;
pub mod store;

use ot_client::domain::{
    ActionShortcut, ActionSuggestion, ChatId, CheckoutId, ProjectAction, ProjectActionId,
    ProjectActionPatch, ProjectConfig,
};
use ot_client::domain::{Patch, RepositoryId};

pub use checkout::resolve_checkout;
pub use rows::{ActionRunRowView, ActionRunState};
pub use settings::{
    ActionFormView, ActionSettingsRowView, ActionSuggestionRowView, ActionSuggestionsView,
    ActionsInput, ActionsLabelsView, ActionsSettings, ActionsSettingsView,
};
pub use shared::{
    ConfigSources, ProjectConfigBlock, ProjectConfigInput, ProjectConfigSettingView,
    ProjectConfigView, SharedActionDialogView, SharedActionRowView, SharedActionWrite,
};
pub use shortcut::shortcut_hint;
pub use store::Actions;

use crate::client::ClientFailure;

/// What an own action does besides running when asked (plan 01a2bf50).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionOptions {
    pub run_on_settle: bool,
    pub stop_on_settle: bool,
    pub preview_url: Option<String>,
    pub open_preview: bool,
}

/// One write to a repository's actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionWrite {
    Create {
        name: String,
        command: String,
        shortcut: Option<ActionShortcut>,
        options: ActionOptions,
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

    /// An update of everything the form holds at once.
    #[must_use]
    pub fn update(
        id: ProjectActionId,
        name: String,
        command: String,
        shortcut: Option<ActionShortcut>,
        options: ActionOptions,
    ) -> Self {
        Self::Update {
            id,
            patch: ProjectActionPatch {
                name: Some(name),
                command: Some(command),
                shortcut: shortcut.map_or(Patch::Clear, Patch::Set),
                run_on_settle: Some(options.run_on_settle),
                stop_on_settle: Some(options.stop_on_settle),
                preview_url: options.preview_url.map_or(Patch::Clear, Patch::Set),
                open_preview: Some(options.open_preview),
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
    /// The user's decision about a shared action was written; on success `outcome` is the
    /// repository's list after it.
    SharedWritten {
        repository_id: RepositoryId,
        write: SharedActionWrite,
        outcome: Result<Vec<ProjectAction>, ClientFailure>,
    },
    /// `projectConfig.get` answered.
    ConfigLoaded {
        repository_id: RepositoryId,
        outcome: Result<ProjectConfig, ClientFailure>,
        /// Where the settings the file may give come from now; none when they could not be read.
        sources: Option<ConfigSources>,
    },
    /// The daemon did not run a shared action: it is not approved as the file has it now, whatever
    /// the list here said.
    RunRefused {
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    },
}
