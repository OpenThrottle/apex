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
}

impl CleanupPolicy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Merged => "merged",
            Self::Inactive => "inactive",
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
}

impl CleanupAction {
    /// The `events.kind` this decision is recorded under.
    #[must_use]
    pub const fn event_kind(self) -> &'static str {
        match self {
            Self::WouldRemove => "worktree.wouldRemove",
            Self::Removed => "worktree.removed",
            Self::Refused => "worktree.refused",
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
