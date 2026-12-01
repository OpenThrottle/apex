//! Application errors and their JSON-RPC codes.

use jsonrpsee::types::{ErrorObject, ErrorObjectOwned};
use ot_domain::{PlanId, ProjectId, Repository, RepositoryId};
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
            Self::RunTargetAmbiguous { .. } => codes::RUN_TARGET_AMBIGUOUS,
            Self::RunTargetNone { .. } => codes::RUN_TARGET_NONE,
        }
    }

    /// The conflict an error response carries, if it is one.
    #[must_use]
    pub fn from_error(err: &ErrorObject<'_>) -> Option<Self> {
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
            ApiError::Internal(_) => codes::INTERNAL,
        };
        match err {
            ApiError::Conflict(conflict) => Self::owned(code, conflict.to_string(), Some(conflict)),
            other => Self::owned(code, other.to_string(), None::<()>),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
