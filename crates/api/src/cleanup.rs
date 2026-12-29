//! Wire types for worktree cleanup (OT plan 4ae66d2c): `worktrees.cleanupPreview` and `worktrees.cleanupNow`.

use ot_domain::{CheckoutId, RepositoryId, UnixMillis};
use serde::{Deserialize, Serialize};

/// Which cleanup policy picked a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CleanupPolicy {
    /// Its plans and chats were deleted.
    Deleted,
    /// Its branch was merged.
    Merged,
    /// Nothing touched it for the configured number of days.
    Inactive,
    /// Not a removal policy: a finished run's worktree is kept, only its `target/` is freed.
    BuildOutput,
}

impl CleanupPolicy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Merged => "merged",
            Self::Inactive => "inactive",
            Self::BuildOutput => "buildOutput",
        }
    }
}

/// What cleanup did, or would do, with a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CleanupAction {
    /// A policy picked it and no guard objects; a preview or a dry run stops here.
    WouldRemove,
    /// It was removed and deregistered.
    Removed,
    /// A policy picked it, but a guard (or git) refused.
    Refused,
    /// The worktree stays but folders in it would be deleted; a preview or a dry run stops here.
    /// Under policy `buildOutput` that is a finished run's `target/`; under another one, the
    /// packages and caches of a worktree kept for its local changes.
    WouldFree,
    /// Those folders were deleted. The worktree, its other files and its branch are untouched.
    Freed,
}

impl CleanupAction {
    /// The `events.kind` this decision is recorded under.
    #[must_use]
    pub const fn event_kind(self) -> &'static str {
        match self {
            Self::WouldRemove => "worktree.wouldRemove",
            Self::Removed => "worktree.removed",
            Self::Refused => "worktree.refused",
            Self::WouldFree => "worktree.wouldFree",
            Self::Freed => "worktree.freed",
        }
    }
}

/// One cleanup decision about one managed worktree. A worktree no enabled policy picked has no
/// entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCleanupEntry {
    pub checkout_id: CheckoutId,
    pub path: String,
    pub branch: Option<String>,
    pub repository_id: RepositoryId,
    pub policy: CleanupPolicy,
    pub action: CleanupAction,
    /// Why, in a sentence: what the policy saw, or what the guard objected to.
    pub reason: String,
    /// The worktrees of the multi-repository thread this one belongs to, this one included, in
    /// the chat's order (OT plan a2a61f62, decision 8). Cleanup treats them as one unit: this one
    /// entry stands for all of them, and none of the others has an entry of its own. Empty for a
    /// worktree that is not part of a thread; absent in events recorded before threads existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thread_checkout_ids: Vec<CheckoutId>,
    /// The packages and caches deleted, or to be deleted, from a worktree kept for its local
    /// changes. Empty for every other decision, build output included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub freed: Vec<FreedFolder>,
}

/// A folder cleanup deleted, or would delete, from a worktree it keeps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreedFolder {
    /// The worktree it is in: a thread's decision covers several.
    pub checkout_id: CheckoutId,
    /// Below the worktree: `packages/web/node_modules`.
    pub path: String,
    /// What deleting it frees. A file also linked from elsewhere counts for nothing.
    pub bytes: u64,
}

/// A [`WorktreeCleanupEntry`] as recorded in the `events` table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCleanupEvent {
    pub event_id: i64,
    pub at: UnixMillis,
    #[serde(flatten)]
    pub entry: WorktreeCleanupEntry,
}
