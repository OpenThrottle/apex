//! Store errors.

use std::path::PathBuf;

use ot_api::domain::{
    ChainRefusal, ChatId, ChatTurnId, LoopRefusal, PlanId, ProjectId, Repository, RepositoryId,
};
use ot_automation::AutomationError;

/// A rule that refused a request that was otherwise well formed (ADR-25). Each is its own variant
/// so a caller (the API layer) maps it by type, never by reading the message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// A project's plan still runs in the repository, so it cannot be unlinked from the project.
    #[error(
        "repository {repository_id} cannot be unlinked from project {project_id}: {plans} of \
         its plans run in it"
    )]
    RepositoryInUse {
        project_id: ProjectId,
        repository_id: RepositoryId,
        plans: u32,
    },
    /// A repository with checkouts or work-ledger rows is archived, not deleted.
    #[error(
        "repository {repository_id} has history ({checkouts} checkouts, {artifacts} ledger \
         rows) and cannot be deleted; archive it instead"
    )]
    RepositoryHasHistory {
        repository_id: RepositoryId,
        checkouts: u32,
        artifacts: u32,
    },
    /// A plan's repository must be one of its project's repositories.
    #[error("repository {repository_id} is not one of project {project_id}'s repositories")]
    RepositoryNotInProject {
        project_id: ProjectId,
        repository_id: RepositoryId,
    },
    /// An avatar must be PNG, JPEG or WebP.
    #[error("unsupported avatar type {0:?}: use image/png, image/jpeg or image/webp")]
    AvatarType(String),
    #[error("an avatar cannot be empty")]
    AvatarEmpty,
    #[error("an avatar is {len} bytes; the most allowed is {max}")]
    AvatarTooLarge { len: usize, max: usize },
    /// The plan names no repository and its project has several active ones.
    #[error(
        "plan {plan_id} could run in {} repositories: pick one on the plan",
        candidates.len()
    )]
    RunTargetAmbiguous {
        plan_id: PlanId,
        project_id: ProjectId,
        candidates: Vec<Repository>,
    },
    /// The plan has no repository, and neither does its project (or it has no project).
    #[error("plan {plan_id} has no repository to run in")]
    RunTargetNone {
        plan_id: PlanId,
        project_id: Option<ProjectId>,
    },
    /// A permission request already has its answer; it is answered once.
    #[error("permission request {request_id} of turn {turn_id} is already answered")]
    PermissionAlreadyAnswered {
        turn_id: ChatTurnId,
        request_id: String,
    },
    /// The turn is no longer running, so a user cannot answer its permission request.
    #[error("turn {turn_id} is no longer running: its permission request cannot be answered")]
    PermissionTurnSettled { turn_id: ChatTurnId },
    /// The chat is archived, so no turn may be added to it.
    #[error("chat {chat_id} is archived")]
    ChatArchived { chat_id: ChatId },
    /// The chat had a turn or changed its resting state after the time the caller acted at.
    #[error("chat {chat_id} was active or changed since")]
    ChatActiveSince { chat_id: ChatId },
    /// A rule that keeps agents inside what a person approved (OT plan 9be2c046).
    #[error("{0}")]
    AutomationGuard(AutomationGuard),
    /// An automation that cannot work was refused when it was saved or fired (plan 9be2c046, D13).
    #[error("{0}")]
    Automation(AutomationError),
    /// A rule of project actions refused the request.
    #[error("{0}")]
    ProjectAction(ProjectActionRefusal),
    /// The project holds as many folders as it may (`PROJECT_FOLDER_CAP`).
    #[error("a project may have at most {max} folders; remove one first")]
    ProjectFolderCap { max: usize },
    /// The project has as many repositories linked as it may (`PROJECT_REPOSITORY_CAP`).
    #[error("a project may have at most {max} repositories; unlink one first")]
    ProjectRepositoryCap { max: usize },
    /// A loop's rules refused the request: an illegal move, a plan already held by an active
    /// loop or a chain entry (decision 4 of plan 01a25266), or a delegation limit.
    #[error("{0}")]
    Loop(LoopRefusal),
    /// A chain's rules refused the request.
    #[error("{0}")]
    Chain(ChainRefusal),
}

impl From<LoopRefusal> for StoreError {
    fn from(refusal: LoopRefusal) -> Self {
        Self::Refused(Refusal::Loop(refusal))
    }
}

impl From<ChainRefusal> for StoreError {
    fn from(refusal: ChainRefusal) -> Self {
        Self::Refused(Refusal::Chain(refusal))
    }
}

/// Why a project action was refused: each is a state of the repository's other actions, not a
/// malformed field (those are `StoreError::Invalid`).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProjectActionRefusal {
    /// The repository holds as many actions as it may.
    #[error("a repository may have at most {max} actions; delete one first")]
    CapReached { max: usize },
    /// Another action of the repository has this name, ignoring case.
    #[error("the repository already has an action named {name:?}")]
    NameTaken { name: String },
    /// Another action of the repository already uses this shortcut.
    #[error("the shortcut {shortcut} is already used by the action {action:?}")]
    ShortcutTaken { shortcut: String, action: String },
}

impl From<ProjectActionRefusal> for StoreError {
    fn from(refusal: ProjectActionRefusal) -> Self {
        Self::Refused(Refusal::ProjectAction(refusal))
    }
}

/// Why an agent's automation request, or one that would skip the user's approval, was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AutomationGuard {
    /// An agent's create must carry an idempotency key.
    #[error("an agent must give an idempotencyKey to create an automation")]
    KeyRequired,
    /// Agents may not make an automation that runs with full access.
    #[error("an agent may not create or change an automation with full access")]
    FullAccess,
    /// Agents may not make an automation that runs in Auto: nobody is there for a review's refusal
    /// to be answered, and the user chose that mode for a thread they watch.
    #[error("an agent may not create or change an automation with Auto access")]
    Auto,
    /// Agents have made as many live automations as they may.
    #[error("agents may have at most {max} automations; delete one first")]
    CapReached { max: u32 },
    /// An agent may change or delete only the automations it created.
    #[error("an agent may change or delete only the automations agents created")]
    NotAgentOwned,
    /// An agent-made automation that the user has not approved cannot be enabled or run.
    #[error("the automation is waiting for your approval in the app")]
    ApprovalPending,
    /// The automation's `allowedCommands` already holds as many entries as it may (plan 01a2804e).
    #[error("this automation already allows {max} commands; remove one in the automation editor")]
    AllowedCommandsFull { max: usize },
}

impl From<AutomationGuard> for StoreError {
    fn from(guard: AutomationGuard) -> Self {
        Self::Refused(Refusal::AutomationGuard(guard))
    }
}

impl From<AutomationError> for StoreError {
    fn from(err: AutomationError) -> Self {
        Self::Refused(Refusal::Automation(err))
    }
}

/// What a store call can fail with.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0} not found")]
    NotFound(&'static str),
    /// The request is well formed but not allowed in the current state: a rule refused it.
    #[error("{0}")]
    Invalid(String),
    /// The run must not check out its pull request: it is from a fork, or may be, and those are not
    /// allowed (plan a499dbeb, A13). The run is skipped.
    #[error("{0}")]
    CheckOutRefused(String),
    /// A rule refused it; see [`Refusal`].
    #[error("{0}")]
    Refused(#[from] Refusal),
    #[error("could not create {0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A stored value the domain types reject: a bad id or status. A bug or a hand edit.
    #[error("corrupt row: {0}")]
    Corrupt(String),
}

impl StoreError {
    pub(crate) fn corrupt(err: impl std::fmt::Display) -> Self {
        Self::Corrupt(err.to_string())
    }

    /// Map a foreign-key failure to "not found" for the referenced row.
    pub(crate) fn or_missing(err: sqlx::Error, what: &'static str) -> Self {
        match &err {
            sqlx::Error::Database(db) if db.is_foreign_key_violation() => Self::NotFound(what),
            _ => Self::Database(err),
        }
    }
}
