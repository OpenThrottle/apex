//! Application errors and their JSON-RPC codes.

use jsonrpsee::types::{ErrorObject, ErrorObjectOwned};
use ot_domain::{
    ChainRefusal, ChatId, ChatTurnId, ContextItemId, ContextSourceKind, LoopRefusal, PlanId,
    ProjectId, PublishStep, Repository, RepositoryId,
};
use serde::{Deserialize, Serialize};

/// Application error codes, in the JSON-RPC server-defined range.
pub mod codes {
    pub const FORBIDDEN: i32 = -32003;
    pub const NOT_FOUND: i32 = -32004;
    /// A project's plan still runs in the repository, so it cannot be unlinked (ADR-25).
    pub const REPOSITORY_IN_USE: i32 = -32010;
    /// The repository has checkouts or ledger rows: archive it instead of deleting it.
    pub const REPOSITORY_HAS_HISTORY: i32 = -32011;
    /// A plan's repository must be one of its project's repositories.
    pub const REPOSITORY_NOT_IN_PROJECT: i32 = -32012;
    pub const AVATAR_TOO_LARGE: i32 = -32013;
    pub const AVATAR_TYPE: i32 = -32014;
    /// The plan's run target is ambiguous: pick a repository on the plan.
    pub const RUN_TARGET_AMBIGUOUS: i32 = -32015;
    /// The plan has no repository to run in.
    pub const RUN_TARGET_NONE: i32 = -32016;
    /// A field of a request is wrong: `data` is a [`FieldError`](super::FieldError).
    pub const INVALID_FIELD: i32 = -32017;
    /// The permission request already has its answer.
    pub const PERMISSION_ALREADY_ANSWERED: i32 = -32018;
    /// The turn is no longer running, so its permission request cannot be answered.
    pub const PERMISSION_TURN_SETTLED: i32 = -32019;
    /// An MCP App's server could not be started or reached, or refused (plan 01a2344c).
    pub const APP_UNAVAILABLE: i32 = -32020;
    /// Chats this chat delegated are still running: cancel them first, or ask for that (plan
    /// 01a2344c).
    pub const CHILDREN_RUNNING: i32 = -32021;
    /// The folder is not a git repository: `data` is a [`Conflict::NotARepository`], and asking
    /// again with `initialise` runs `git init` there.
    pub const NOT_A_REPOSITORY: i32 = -32022;
    /// Publishing a repository stopped part way: `data` is a [`Conflict::PublishIncomplete`]
    /// naming the steps that finished, and asking again resumes after them.
    pub const PUBLISH_INCOMPLETE: i32 = -32023;
    /// A rule of project actions refused the request: `data` is a [`Conflict`] naming it.
    pub const ACTION_REFUSED: i32 = -32024;
    /// A repository's checkout cannot be used (missing, not a git repository, or another
    /// repository's): `data` is a [`Conflict::CheckoutUnusable`].
    pub const CHECKOUT_UNUSABLE: i32 = -32025;
    /// A project already holds as many folders or repositories as it may: `data` is a
    /// [`Conflict`] naming which.
    pub const PROJECT_CAP_REACHED: i32 = -32026;
    /// A turn of the chat is queued or running, so it cannot be rewound (OT plan a2a61f62).
    pub const CHAT_BUSY: i32 = -32027;
    /// The chat is archived, so it takes no new turn until it is unarchived (`chat.unarchive`).
    pub const CHAT_ARCHIVED: i32 = -32028;
    /// The chat had a turn or changed its resting state after the call's `ifNotActiveSince`.
    pub const CHAT_ACTIVE_SINCE: i32 = -32039;
    /// A loop's rules refused the request (the plan is held by another loop or a chain entry, an
    /// illegal move, a delegation limit): `data` is a [`Conflict::Loop`] whose `kind` names it.
    pub const LOOP_REFUSED: i32 = -32030;
    /// A chain's rules refused the request: `data` is a [`Conflict::Chain`] whose `kind` names
    /// the rule.
    pub const CHAIN_REFUSED: i32 = -32031;
    /// An uploaded attachment is larger than `MAX_ATTACHMENT_BYTES`.
    pub const ATTACHMENT_TOO_LARGE: i32 = -32032;
    /// An uploaded attachment's bytes are not a PNG, JPEG, GIF or WebP image.
    pub const ATTACHMENT_TYPE: i32 = -32033;
    /// A context item's source has nothing to refresh: `data` is a
    /// [`Conflict::ContextRefreshUnsupported`].
    pub const CONTEXT_REFRESH_UNSUPPORTED: i32 = -32034;
    /// A context item's source could not be read, so its stored copy is as it was: `data` is a
    /// [`Conflict::ContextRefreshFailed`].
    pub const CONTEXT_REFRESH_FAILED: i32 = -32035;
    /// A subscription's `since` is below how far events were pruned, so some events after it are
    /// gone: forget what was cached and subscribe again from now.
    pub const EVENT_CURSOR_TOO_OLD: i32 = -32036;
    /// A root folder of the project already covers the folder: `data` is a
    /// [`Conflict::FolderCoveredByRoot`] naming the root.
    pub const FOLDER_COVERED_BY_ROOT: i32 = -32037;
    /// The automation already allows as many commands as it may, so another cannot be added: `data`
    /// is a [`Conflict::AllowedCommandsFull`] (plan 01a2804e).
    pub const ALLOWED_COMMANDS_FULL: i32 = -32038;
    pub const CANNOT_STEER: i32 = -32039;
    /// A turn of the chat is queued or running, so its files cannot be saved (plan 01a29eaa).
    pub const TURN_RUNNING: i32 = -32040;
    /// The file changed on disk since it was read, so the save is refused (plan 01a29eaa).
    pub const CHANGED_ON_DISK: i32 = -32041;
    /// The call was renamed or removed since this client was built: update the client.
    pub const CLIENT_OUTDATED: i32 = -32042;
    /// JSON-RPC's "method not found": the daemon is older than the client, or does not offer the
    /// call to this device or agent.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID: i32 = -32602;
    pub const INTERNAL: i32 = -32603;
}

/// A well-formed request that a rule refused in the current state (ADR-25). It travels as the
/// JSON-RPC error's `data`, so a client switches on the variant (or the code) and never reads the
/// message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "camelCase")]
pub enum Conflict {
    #[error(
        "repository {repository_id} cannot be unlinked from project {project_id}: {plans} of \
         its plans run in it"
    )]
    #[serde(rename_all = "camelCase")]
    RepositoryInUse {
        project_id: ProjectId,
        repository_id: RepositoryId,
        plans: u32,
    },
    #[error(
        "repository {repository_id} has history ({checkouts} checkouts, {artifacts} ledger \
         rows) and cannot be deleted; archive it instead"
    )]
    #[serde(rename_all = "camelCase")]
    RepositoryHasHistory {
        repository_id: RepositoryId,
        checkouts: u32,
        artifacts: u32,
    },
    #[error("repository {repository_id} is not one of project {project_id}'s repositories")]
    #[serde(rename_all = "camelCase")]
    RepositoryNotInProject {
        project_id: ProjectId,
        repository_id: RepositoryId,
    },
    #[error("an avatar is {len} bytes; the most allowed is {max}")]
    AvatarTooLarge { len: u64, max: u64 },
    #[error("unsupported avatar type {mime:?}: use image/png, image/jpeg or image/webp")]
    AvatarType { mime: String },
    #[error("an attachment is {len} bytes; the most allowed is {max}")]
    AttachmentTooLarge { len: u64, max: u64 },
    /// Told from the bytes themselves, never from a name or a claimed type.
    #[error("unsupported attachment: the bytes are not a PNG, JPEG, GIF or WebP image")]
    AttachmentType,
    #[error("plan {plan_id} could run in {} repositories: pick one on the plan", candidates.len())]
    #[serde(rename_all = "camelCase")]
    RunTargetAmbiguous {
        plan_id: PlanId,
        project_id: ProjectId,
        /// The project's active repositories, by name.
        candidates: Vec<Repository>,
    },
    #[error("plan {plan_id} has no repository to run in: set one on the plan or its project")]
    #[serde(rename_all = "camelCase")]
    RunTargetNone {
        plan_id: PlanId,
        project_id: Option<ProjectId>,
    },
    /// `chat.steer` for a run that takes no messages while it runs; `why` says why, for people.
    /// The message stays queued.
    #[error("{why}; the message stays queued")]
    #[serde(rename_all = "camelCase")]
    CannotSteer { driver: String, why: String },
    #[error("permission request {request_id} of turn {turn_id} is already answered")]
    #[serde(rename_all = "camelCase")]
    PermissionAlreadyAnswered {
        turn_id: ChatTurnId,
        request_id: String,
    },
    #[error("turn {turn_id} is no longer running: its permission request cannot be answered")]
    #[serde(rename_all = "camelCase")]
    PermissionTurnSettled { turn_id: ChatTurnId },
    /// The MCP server behind an app could not be started or reached, or answered with an error;
    /// `message` says which, for people.
    #[error("{message}")]
    AppUnavailable { server: String, message: String },
    /// Chats this chat delegated (or theirs) are still running, so it cannot be archived or
    /// deleted until they are cancelled (plan 01a2344c).
    #[error("chat {chat_id} has {running} delegated chats still running: cancel them first")]
    #[serde(rename_all = "camelCase")]
    ChildrenRunning { chat_id: ChatId, running: u32 },
    /// The folder is not a git repository. `file_count` is how many files it holds (counting
    /// stops at a large cap), so a client can warn before it offers `initialise`.
    #[error("{path} is not a git repository ({file_count} files)")]
    #[serde(rename_all = "camelCase")]
    NotARepository { path: String, file_count: u32 },
    /// `repository.publish` did some of its steps and then failed. Creating the remote cannot be
    /// undone, so what finished stays: `finished` lists it, `failed` is the step that stopped
    /// and `message` why. Asking again resumes (an existing `origin` skips creating a remote).
    #[error("{}", publish_message(finished, *failed, message, web_url.as_deref()))]
    #[serde(rename_all = "camelCase")]
    PublishIncomplete {
        repository_id: RepositoryId,
        /// The steps that finished, in order.
        finished: Vec<PublishStep>,
        /// The step that failed.
        failed: PublishStep,
        /// Why it failed, in the tool's own words.
        message: String,
        /// The created remote's page, once it exists.
        web_url: Option<String>,
        /// The URL `origin` points at, once it is added.
        remote_url: Option<String>,
    },
    /// The repository's primary checkout cannot be used for what was asked (an issue tracker's
    /// CLI runs in it, a publish pushes from it): `problem` says why and `path` is the folder.
    #[error("{}", checkout_message(repository_name, path.as_deref(), problem))]
    #[serde(rename_all = "camelCase")]
    CheckoutUnusable {
        repository_id: RepositoryId,
        repository_name: String,
        /// The checkout's folder; `None` when the repository has no primary checkout at all.
        path: Option<String>,
        problem: CheckoutProblem,
    },
    /// A turn of the chat is queued or running, so its repositories cannot be rewound.
    #[error("chat {chat_id} has a turn queued or running: wait for it or cancel it first")]
    #[serde(rename_all = "camelCase")]
    ChatBusy { chat_id: ChatId },
    /// A turn of the chat is queued or running, so `chat.files.write` is refused.
    #[error("chat {chat_id} has a turn queued or running: wait for it to finish")]
    #[serde(rename_all = "camelCase")]
    TurnRunning { chat_id: ChatId },
    /// The file is no longer as it was when read: `chat.files.write` is refused unless it
    /// overwrites.
    #[error("{path} changed on disk since it was read")]
    #[serde(rename_all = "camelCase")]
    ChangedOnDisk { path: String },
    /// The chat is archived: `chat.send` is refused until `chat.unarchive`.
    #[error("chat {chat_id} is archived: unarchive it to send to it")]
    #[serde(rename_all = "camelCase")]
    ChatArchived { chat_id: ChatId },
    /// The chat had a turn, or was settled, reactivated, snoozed or woken, after the call's
    /// `ifNotActiveSince`: it was left as it is.
    #[error("chat {chat_id} was active or changed since: it was left as it is")]
    #[serde(rename_all = "camelCase")]
    ChatActiveSince { chat_id: ChatId },
    /// The repository holds as many actions as it may.
    #[error("a repository may have at most {max} actions; delete one first")]
    ActionCapReached { max: u32 },
    /// Another action of the repository has this name, ignoring case.
    #[error("the repository already has an action named {name:?}")]
    ActionNameTaken { name: String },
    /// Another action of the repository already uses this shortcut.
    #[error("the shortcut {shortcut} is already used by the action {action:?}")]
    ActionShortcutTaken { shortcut: String, action: String },
    /// A shared action cannot be changed, deleted or moved: the repository's file says what it is.
    #[error("this action is shared by the repository: change it in .openthrottle/project.json")]
    ActionIsShared,
    /// A shared action runs only as the user approved it. `changed`: it was approved, and is no
    /// longer what was approved.
    #[error("{}", not_approved_message(name, *changed))]
    SharedActionNotApproved { name: String, changed: bool },
    /// The project holds as many folders as it may.
    #[error("a project may have at most {max} folders; remove one first")]
    ProjectFolderCapReached { max: u32 },
    /// The project has as many repositories linked as it may.
    #[error("a project may have at most {max} repositories; unlink one first")]
    ProjectRepositoryCapReached { max: u32 },
    /// `path` is a repository up to three levels inside `root`, one of the project's root folders,
    /// whose discovery already finds and links it: a second, external folder would only duplicate it.
    #[error("{path} is already covered by the project's root folder {root}")]
    FolderCoveredByRoot { path: String, root: String },
    /// The automation's `allowedCommands` already holds `max` entries, so "Allow on every run" is
    /// refused until one is removed in the automation editor (plan 01a2804e).
    #[error("this automation already allows {max} commands; remove one in the automation editor")]
    AllowedCommandsFull { max: u32 },
    /// A loop's rules refused the request.
    #[error("{0}")]
    Loop(LoopRefusal),
    /// A chain's rules refused the request.
    #[error("{0}")]
    Chain(ChainRefusal),
    /// `project.context.refresh` on an item whose source keeps no copy to bring up to date.
    #[error("refresh is not supported for this source ({source_kind})")]
    #[serde(rename_all = "camelCase")]
    ContextRefreshUnsupported {
        item_id: ContextItemId,
        source_kind: ContextSourceKind,
    },
    /// `project.context.refresh` could not read the source; the copy made before is kept.
    #[error("the context item could not be refreshed: {message}")]
    #[serde(rename_all = "camelCase")]
    ContextRefreshFailed {
        item_id: ContextItemId,
        message: String,
    },
}

/// Why a primary checkout cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CheckoutProblem {
    /// The repository has no primary checkout registered.
    NoPrimary,
    /// The folder is gone, or is not a folder.
    Missing,
    /// The folder is not a git work tree.
    NotGit,
    /// The folder's `origin` is another repository than the one it is registered to.
    #[serde(rename_all = "camelCase")]
    OriginMismatch {
        /// The checkout's own `origin`.
        origin: String,
        /// The repository's remote.
        remote: String,
    },
}

/// A sentence naming the repository and the folder, for logs and for clients that do not switch on
/// the variant.
fn checkout_message(name: &str, path: Option<&str>, problem: &CheckoutProblem) -> String {
    let at = path.map_or_else(String::new, |path| format!(" at {path}"));
    match problem {
        CheckoutProblem::NoPrimary => format!("{name} has no primary checkout"),
        CheckoutProblem::Missing => format!("the checkout for {name}{at} is missing"),
        CheckoutProblem::NotGit => format!("the checkout for {name}{at} is not a git repository"),
        CheckoutProblem::OriginMismatch { origin, remote } => {
            format!("the checkout for {name}{at} has origin {origin}, not {remote}")
        }
    }
}

fn not_approved_message(name: &str, changed: bool) -> String {
    if changed {
        format!("the shared action {name:?} changed since you approved it: approve it again")
    } else {
        format!("the shared action {name:?} is not approved yet")
    }
}

/// "remote created at <url>, origin added, push failed: <reason>".
fn publish_message(
    finished: &[PublishStep],
    failed: PublishStep,
    reason: &str,
    web_url: Option<&str>,
) -> String {
    let mut parts: Vec<String> = finished
        .iter()
        .map(|step| match (step, web_url) {
            (PublishStep::CreateRemote, Some(url)) => format!("{} at {url}", step.done()),
            _ => step.done().to_owned(),
        })
        .collect();
    let failed = match failed {
        PublishStep::CreateRemote => "creating the remote",
        PublishStep::AddOrigin => "adding origin",
        PublishStep::Push => "push",
        PublishStep::Register => "registering the repository",
    };
    parts.push(format!("{failed} failed: {reason}"));
    parts.join(", ")
}

impl Conflict {
    /// The JSON-RPC code this conflict travels under.
    #[must_use]
    pub const fn code(&self) -> i32 {
        match self {
            Self::RepositoryInUse { .. } => codes::REPOSITORY_IN_USE,
            Self::RepositoryHasHistory { .. } => codes::REPOSITORY_HAS_HISTORY,
            Self::RepositoryNotInProject { .. } => codes::REPOSITORY_NOT_IN_PROJECT,
            Self::AvatarTooLarge { .. } => codes::AVATAR_TOO_LARGE,
            Self::AvatarType { .. } => codes::AVATAR_TYPE,
            Self::AttachmentTooLarge { .. } => codes::ATTACHMENT_TOO_LARGE,
            Self::AttachmentType => codes::ATTACHMENT_TYPE,
            Self::RunTargetAmbiguous { .. } => codes::RUN_TARGET_AMBIGUOUS,
            Self::RunTargetNone { .. } => codes::RUN_TARGET_NONE,
            Self::CannotSteer { .. } => codes::CANNOT_STEER,
            Self::PermissionAlreadyAnswered { .. } => codes::PERMISSION_ALREADY_ANSWERED,
            Self::PermissionTurnSettled { .. } => codes::PERMISSION_TURN_SETTLED,
            Self::AppUnavailable { .. } => codes::APP_UNAVAILABLE,
            Self::ChildrenRunning { .. } => codes::CHILDREN_RUNNING,
            Self::ChatBusy { .. } => codes::CHAT_BUSY,
            Self::TurnRunning { .. } => codes::TURN_RUNNING,
            Self::ChangedOnDisk { .. } => codes::CHANGED_ON_DISK,
            Self::ChatArchived { .. } => codes::CHAT_ARCHIVED,
            Self::ChatActiveSince { .. } => codes::CHAT_ACTIVE_SINCE,
            Self::NotARepository { .. } => codes::NOT_A_REPOSITORY,
            Self::PublishIncomplete { .. } => codes::PUBLISH_INCOMPLETE,
            Self::CheckoutUnusable { .. } => codes::CHECKOUT_UNUSABLE,
            Self::ActionCapReached { .. }
            | Self::ActionNameTaken { .. }
            | Self::ActionShortcutTaken { .. }
            | Self::ActionIsShared
            | Self::SharedActionNotApproved { .. } => codes::ACTION_REFUSED,
            Self::ProjectFolderCapReached { .. } | Self::ProjectRepositoryCapReached { .. } => {
                codes::PROJECT_CAP_REACHED
            }
            Self::FolderCoveredByRoot { .. } => codes::FOLDER_COVERED_BY_ROOT,
            Self::AllowedCommandsFull { .. } => codes::ALLOWED_COMMANDS_FULL,
            Self::Loop(_) => codes::LOOP_REFUSED,
            Self::Chain(_) => codes::CHAIN_REFUSED,
            Self::ContextRefreshUnsupported { .. } => codes::CONTEXT_REFRESH_UNSUPPORTED,
            Self::ContextRefreshFailed { .. } => codes::CONTEXT_REFRESH_FAILED,
        }
    }

    /// The conflict an error response carries, if it is one.
    #[must_use]
    pub fn from_error(err: &ErrorObject<'_>) -> Option<Self> {
        serde_json::from_str(err.data()?.get()).ok()
    }
}

/// The field of an automation an [`ApiError::Field`] is about, so an editor shows the message beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomationField {
    Name,
    Prompt,
    /// The shell line an automation runs instead of a prompt.
    Command,
    /// What it does when it fires while already running.
    Overlap,
    /// The timing: the time of day, weekdays, date or interval.
    Spec,
    Timezone,
    /// The repository or checkout.
    Workspace,
    BaseBranch,
    Driver,
    Model,
    Effort,
    Access,
    Destination,
    Timeout,
    /// The commands a run may use without asking.
    AllowedCommands,
    /// How many per-run worktrees are kept.
    KeepWorktrees,
    /// The age limit of per-run worktrees.
    KeepDays,
    /// The tags every run gets.
    Tags,
}

impl AutomationField {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Prompt => "prompt",
            Self::Command => "command",
            Self::Overlap => "overlap",
            Self::Spec => "spec",
            Self::Timezone => "timezone",
            Self::Workspace => "workspace",
            Self::BaseBranch => "baseBranch",
            Self::Driver => "driver",
            Self::Model => "model",
            Self::Effort => "effort",
            Self::Access => "access",
            Self::Destination => "destination",
            Self::Timeout => "timeout",
            Self::AllowedCommands => "allowedCommands",
            Self::KeepWorktrees => "keepWorktrees",
            Self::KeepDays => "keepDays",
            Self::Tags => "tags",
        }
    }
}

/// A request refused because one field is wrong. It travels as the JSON-RPC error's `data`, so a
/// client switches on `field` and shows `message` beside it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{}: {message}", field.as_str())]
#[serde(rename_all = "camelCase")]
pub struct FieldError {
    pub field: AutomationField,
    pub message: String,
}

impl FieldError {
    #[must_use]
    pub fn new(field: AutomationField, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }

    /// The field error an error response carries, if it is one.
    #[must_use]
    pub fn from_error(err: &ErrorObject<'_>) -> Option<Self> {
        if err.code() != codes::INVALID_FIELD {
            return None;
        }
        serde_json::from_str(err.data()?.get()).ok()
    }
}

/// What a method can fail with. The service maps its errors into one of these.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0} not found")]
    NotFound(String),
    /// The caller is known but may not do this (a paired phone starting a pairing, say).
    #[error("not allowed: {0}")]
    Forbidden(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    /// A rule refused it; the code and `data` say which.
    #[error("{0}")]
    Conflict(Conflict),
    /// One field of the request is wrong; the code and `data` say which.
    #[error("{0}")]
    Field(FieldError),
    /// The event cursor a subscription resumes from is older than the events kept.
    #[error("event cursor too old: {0}")]
    EventCursorTooOld(String),
    /// The client calls something by the name an older daemon knew it under. The message is the
    /// whole sentence, since that client shows it as it is.
    #[error("{0}")]
    ClientOutdated(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<ApiError> for ErrorObjectOwned {
    fn from(err: ApiError) -> Self {
        let code = match &err {
            ApiError::Forbidden(_) => codes::FORBIDDEN,
            ApiError::NotFound(_) => codes::NOT_FOUND,
            ApiError::Invalid(_) => codes::INVALID,
            ApiError::Conflict(conflict) => conflict.code(),
            ApiError::Field(_) => codes::INVALID_FIELD,
            ApiError::EventCursorTooOld(_) => codes::EVENT_CURSOR_TOO_OLD,
            ApiError::ClientOutdated(_) => codes::CLIENT_OUTDATED,
            ApiError::Internal(_) => codes::INTERNAL,
        };
        match err {
            ApiError::Conflict(conflict) => Self::owned(code, conflict.to_string(), Some(conflict)),
            ApiError::Field(field) => Self::owned(code, field.to_string(), Some(field)),
            other => Self::owned(code, other.to_string(), None::<()>),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_domain::{ChainEntryState, ChainId, LoopId, PlanHolder};

    #[test]
    fn a_conflict_round_trips_through_the_error_object() {
        let conflict = Conflict::RepositoryHasHistory {
            repository_id: RepositoryId::new_v7(),
            checkouts: 2,
            artifacts: 1,
        };
        let object: ErrorObjectOwned = ApiError::Conflict(conflict.clone()).into();
        assert_eq!(object.code(), codes::REPOSITORY_HAS_HISTORY);
        assert_eq!(Conflict::from_error(&object), Some(conflict));
        let plain: ErrorObjectOwned = ApiError::Invalid("x".to_owned()).into();
        assert_eq!(Conflict::from_error(&plain), None);
        let stale: ErrorObjectOwned = ApiError::EventCursorTooOld("x".to_owned()).into();
        assert_eq!(stale.code(), codes::EVENT_CURSOR_TOO_OLD);
    }

    #[test]
    fn loop_and_chain_refusals_round_trip_through_the_error_object() {
        let busy = Conflict::Loop(LoopRefusal::PlanBusy {
            plan_id: PlanId::new_v7(),
            holder: PlanHolder::Chain {
                chain_id: ChainId::new_v7(),
                name: "Queue".to_owned(),
                state: ChainEntryState::Queued,
            },
        });
        let deep = Conflict::Loop(LoopRefusal::TooDeep {
            parent_loop_id: LoopId::new_v7(),
            depth: 2,
            max: 2,
        });
        let many = Conflict::Loop(LoopRefusal::TooManyChildren {
            parent_loop_id: LoopId::new_v7(),
            max: 5,
        });
        for conflict in [busy, deep, many] {
            let object: ErrorObjectOwned = ApiError::Conflict(conflict.clone()).into();
            assert_eq!(object.code(), codes::LOOP_REFUSED);
            assert_eq!(Conflict::from_error(&object), Some(conflict));
        }
        let chain = Conflict::Chain(ChainRefusal::NothingQueued {
            chain_id: ChainId::new_v7(),
        });
        let object: ErrorObjectOwned = ApiError::Conflict(chain.clone()).into();
        assert_eq!(object.code(), codes::CHAIN_REFUSED);
        assert_eq!(Conflict::from_error(&object), Some(chain));
    }

    #[test]
    fn an_incomplete_publish_names_what_finished() {
        let conflict = Conflict::PublishIncomplete {
            repository_id: RepositoryId::new_v7(),
            finished: vec![PublishStep::CreateRemote, PublishStep::AddOrigin],
            failed: PublishStep::Push,
            message: "denied".to_owned(),
            web_url: Some("https://h/o/r".to_owned()),
            remote_url: None,
        };
        assert_eq!(
            conflict.to_string(),
            "remote created at https://h/o/r, origin added, push failed: denied"
        );
        let object: ErrorObjectOwned = ApiError::Conflict(conflict.clone()).into();
        assert_eq!(object.code(), codes::PUBLISH_INCOMPLETE);
        assert_eq!(Conflict::from_error(&object), Some(conflict));
    }

    #[test]
    fn a_field_error_round_trips_through_the_error_object() {
        let field = FieldError::new(AutomationField::BaseBranch, "no such branch");
        let object: ErrorObjectOwned = ApiError::Field(field.clone()).into();
        assert_eq!(object.code(), codes::INVALID_FIELD);
        assert_eq!(FieldError::from_error(&object), Some(field));
        assert_eq!(Conflict::from_error(&object), None);
    }
}
