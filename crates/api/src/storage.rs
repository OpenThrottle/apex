//! What the daemon's data takes on disk and the Reclaim that shrinks it (`storage.summary`,
//! `storage.usage`, `storage.reclaim`, OT plan 01a2a1c2).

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
    /// The worktrees automation runs left; a lower bound when `worktrees_capped`.
    pub worktree_bytes: u64,
    /// The walk of the worktrees stopped early or missed one.
    #[serde(default)]
    pub worktrees_capped: bool,
    /// The cached checkouts new worktrees are cloned from (the `fast_clone` worktree setting).
    #[serde(default)]
    pub worktree_cache_bytes: u64,
    /// The walk of the cached checkouts stopped early: they take at least `worktree_cache_bytes`.
    #[serde(default)]
    pub worktree_cache_capped: bool,
    /// `otd`'s own daily log files.
    #[serde(default)]
    pub log_bytes: u64,
    /// The captures `otd` saved by itself: the Browser pane's recordings.
    #[serde(default)]
    pub capture_bytes: u64,
    /// The walk of the captures stopped early: they take at least `capture_bytes`.
    #[serde(default)]
    pub captures_capped: bool,
    /// How long logs and captures are kept; `None` from a daemon that has no such settings.
    #[serde(default)]
    pub retention: Option<StorageRetention>,
}

/// How long logs and captures are kept (`logs.retentionDays`, `captures.retentionDays`, plan
/// 01a2bf4f).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageRetention {
    pub log_days: u32,
    /// How many log files `otd --log-files` keeps, when it was given: it wins over `log_days`.
    pub log_files: Option<u32>,
    /// `None` keeps captures forever.
    pub capture_days: Option<u32>,
}

/// `storage.retentionPreview`: what a value would delete now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPreview {
    pub files: u64,
    pub bytes: u64,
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

/// `storage.summary`: what can be said at once, without walking a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSummary {
    /// The sizes that need no walk, and how long files are kept. Those of the worktrees, the clone
    /// cache, the logs and the captures are 0 here: `storage.usage` measures them.
    pub usage: StorageUsage,
    /// The Reclaim this daemon is running, or how its last one ended; `None` when it ran none.
    #[serde(default)]
    pub reclaim: Option<StorageReclaimState>,
}

/// Where a Reclaim is. It goes on when the client that asked for it stops waiting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum StorageReclaimState {
    Running,
    Done { result: StorageReclaimed },
    Failed { message: String },
}
