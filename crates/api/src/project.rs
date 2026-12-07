//! Wire types for projects, avatars and the run target (ADR-25).

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ot_domain::{AvatarMime, Project, ProjectId, Repository, RepositoryId, UnixMillis};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A project with its repositories and how many plans belong to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub project: Project,
    /// The linked repositories by name, archived ones included (a link outlives archiving).
    pub repository_ids: Vec<RepositoryId>,
    pub plan_count: u32,
    /// Where the project's plans stand, for the list's open-work and updated columns.
    #[serde(default)]
    pub activity: PlanActivity,
}

/// How many of a set of plans (a project's, or those that run in a repository) are still open,
/// and when the set last changed. Computed in the list query itself, never per row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanActivity {
    /// `PENDING`, `QUEUED`, `IN_PROGRESS` and `BLOCKED` plans.
    pub open: u32,
    /// `IN_PROGRESS` plans.
    pub running: u32,
    /// `BLOCKED` plans: the ones that need the user.
    pub blocked: u32,
    /// The newest `updated_at` of the owner itself and of its plans.
    pub last_activity_at: Option<UnixMillis>,
}

/// What `repository.activity` returns per repository: its checkouts and the plans that run in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryActivity {
    pub repository_id: RepositoryId,
    /// Every registered checkout (primary, worktrees and clones), missing ones included.
    pub checkout_count: u32,
    /// Checkouts whose folder is gone (`Checkout::missing_since`).
    pub missing_checkout_count: u32,
    pub plans: PlanActivity,
}

/// Bytes that travel as a standard-alphabet, padded base64 string.
#[derive(Clone, PartialEq, Eq)]
pub struct Base64Bytes(pub Vec<u8>);

impl std::fmt::Debug for Base64Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Base64Bytes({} bytes)", self.0.len())
    }
}

impl Serialize for Base64Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Base64Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD
            .decode(text)
            .map(Self)
            .map_err(|err| serde::de::Error::custom(format!("not base64: {err}")))
    }
}

/// What `project.avatar` returns: the image and the project's `avatarVersion` it belongs to, so a
/// client caches by (id, version).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAvatar {
    pub mime: AvatarMime,
    pub data: Base64Bytes,
    pub version: u32,
}

/// Where a plan's run target came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTargetSource {
    /// The plan's own `repositoryId`.
    Plan,
    /// The plan's project has exactly one active repository.
    Project,
}

/// The repository a run of a plan would use (`plan.runTarget`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTarget {
    pub repository: Repository,
    pub source: RunTargetSource,
    /// The plan's project, when it has one.
    pub project_id: Option<ProjectId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_round_trip_as_standard_base64() -> Result<(), serde_json::Error> {
        let bytes = Base64Bytes(vec![0xfb, 0xff, 0x01]);
        let json = serde_json::to_value(&bytes)?;
        assert_eq!(json, "+/8B");
        assert_eq!(serde_json::from_value::<Base64Bytes>(json)?, bytes);
        assert!(serde_json::from_value::<Base64Bytes>("###".into()).is_err());
        assert!(serde_json::from_value::<Base64Bytes>("-_8B".into()).is_err());
        Ok(())
    }
}
