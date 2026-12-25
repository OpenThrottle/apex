//! What the daemon's data takes on disk and the Reclaim that shrinks it (`storage.usage`,
//! `storage.reclaim`, OT plan 01a2a1c2).

use serde::{Deserialize, Serialize};

/// `storage.usage`: the sizes Settings › Storage and `ot doctor` show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    /// The database file.
    pub database_bytes: u64,
    /// Its write-ahead log.
    pub wal_bytes: u64,
    /// Bytes of the database file that hold no data (free pages): what Reclaim gives back.
    pub free_bytes: u64,
    /// The turn snapshot rows' share of the database (the refs themselves live in git).
    pub snapshot_bytes: u64,
    /// How many turn snapshot rows are kept.
    pub snapshot_count: u64,
    /// The chat attachments' files.
    pub attachment_bytes: u64,
    /// The worktrees scheduled runs left; a lower bound when `worktrees_capped`.
    pub worktree_bytes: u64,
    /// The walk of the worktrees stopped early or missed one.
    #[serde(default)]
    pub worktrees_capped: bool,
}

impl StorageUsage {
    /// The share of the database file that is free pages, in percent.
    #[must_use]
    pub fn free_percent(&self) -> u64 {
        self.free_bytes
            .saturating_mul(100)
            .checked_div(self.database_bytes)
            .unwrap_or(0)
    }
}

/// `storage.reclaim`: what Reclaim did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageReclaimed {
    /// The database and its WAL before.
    pub bytes_before: u64,
    /// The database and its WAL after.
    pub bytes_after: u64,
    /// Events the prune dropped.
    pub events_pruned: u64,
    /// Unsent attachments the cleanup deleted.
    pub attachments_deleted: u64,
}

impl StorageReclaimed {
    /// The bytes given back.
    #[must_use]
    pub fn freed(&self) -> u64 {
        self.bytes_before.saturating_sub(self.bytes_after)
    }
}
