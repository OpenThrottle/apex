//! Events pushed to subscribers.

use ot_domain::{PlanId, ProjectId, RepositoryId, SettingsScope, TaskId, UnixMillis, WorkStatus};
use serde::{Deserialize, Serialize};

/// A task moved to a new status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusChanged {
    /// The event's position in the durable log: pass the last one seen as `since` to resume.
    pub event_id: i64,
    pub task_id: TaskId,
    pub plan_id: PlanId,
    pub status: WorkStatus,
    pub at: UnixMillis,
}

/// What changed about a project, a repository or the settings (ADR-25, OT plan 4ae66d2c). A client refreshes the entity named; it
/// is not a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum Change {
    /// Created, edited, or its repositories linked or unlinked.
    ProjectChanged(ProjectId),
    ProjectDeleted(ProjectId),
    /// The avatar was set or cleared (the project's `avatarVersion` moved).
    ProjectAvatarChanged(ProjectId),
    /// Registered, edited, archived or unarchived, or its checkouts changed.
    RepositoryChanged(RepositoryId),
    RepositoryDeleted(RepositoryId),
    /// A scope's worktree settings (OT plan 4ae66d2c) were saved or reset; refetch `settings.worktrees.get`.
    WorktreeSettingsChanged(SettingsScope),
}

/// A [`Change`] as recorded in the durable `events` table, in the same transaction as the write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityChanged {
    /// Its position in the durable log (shared with task status events): pass the last one seen
    /// as `since` to resume.
    pub event_id: i64,
    pub change: Change,
    pub at: UnixMillis,
}
