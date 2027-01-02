//! `storage.summary`, `storage.usage` and `storage.reclaim` (OT plan 01a2a1c2), and the daily WAL
//! checkpoint.
//!
//! The summary never walks a folder. `storage.usage` does, within `Config::storage_walk_time` in
//! all, and shares a measurement already in progress.

use std::time::{Duration, Instant};

use jsonrpsee::core::RpcResult;
use ot_api::{ApiError, StorageReclaimState, StorageReclaimed, StorageSummary, StorageUsage};
use ot_chat::automation_worktrees;
use tokio::sync::watch;

use crate::Service;
use crate::retention::blocking;
use crate::rpc::store_error;
use crate::single_flight::SingleFlight;

/// How often the WAL is checkpointed in the background.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// How much longer than [`Config::storage_walk_time`](crate::Config::storage_walk_time) a caller
/// waits for the folder sizes: only a disk that does not answer takes it.
const WALK_GRACE: Duration = Duration::from_secs(5);

/// Bytes counted, and whether the count was cut short, so that there are at least that many.
type Size = (u64, bool);

/// The sizes that take a walk.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FolderSizes {
    worktrees: Size,
    caches: Size,
    captures: Size,
    logs: u64,
}

/// The measurement and the Reclaim in progress, each shared by everybody who asks for it.
#[derive(Debug, Default)]
pub(crate) struct StorageState {
    folders: SingleFlight<RpcResult<FolderSizes>>,
    reclaim: SingleFlight<RpcResult<StorageReclaimed>>,
}

impl Service {
    /// What is known without walking a folder.
    pub(crate) async fn storage_summary(&self) -> RpcResult<StorageSummary> {
        let reclaim = &self.storage_state.reclaim;
        let reclaim = if reclaim.is_running() {
            Some(StorageReclaimState::Running)
        } else {
            reclaim.last().map(|ended| match ended {
                Ok(result) => StorageReclaimState::Done { result },
                Err(err) => StorageReclaimState::Failed {
                    message: err.message().to_owned(),
                },
            })
        };
        let mut usage = self.store.storage_usage().await.map_err(store_error)?;
        usage.retention = Some(self.storage_retention().await?);
        Ok(StorageSummary { usage, reclaim })
    }

    pub(crate) async fn storage_usage(&self) -> RpcResult<StorageUsage> {
        let folders = self.folder_sizes().await?;
        // Read after the walks, which can take seconds.
        let mut usage = self.storage_summary().await?.usage;
        (usage.worktree_bytes, usage.worktrees_capped) = folders.worktrees;
        (usage.worktree_cache_bytes, usage.worktree_cache_capped) = folders.caches;
        (usage.capture_bytes, usage.captures_capped) = folders.captures;
        usage.log_bytes = folders.logs;
        Ok(usage)
    }

    /// The folders' sizes, from the measurement in progress when there is one.
    async fn folder_sizes(&self) -> RpcResult<FolderSizes> {
        let service = self.clone();
        let measured = self
            .storage_state
            .folders
            .run(|| async move { service.measure_folders().await });
        let wait = self.config.storage_walk_time + WALK_GRACE;
        match tokio::time::timeout(wait, measured).await {
            Ok(Some(sizes)) => sizes,
            Ok(None) => {
                Err(ApiError::Internal("measuring the folders stopped early".to_owned()).into())
            }
            Err(_) => {
                tracing::warn!("a folder does not answer, so its size is unknown");
                Ok(FolderSizes {
                    worktrees: (0, true),
                    caches: (0, true),
                    captures: (0, true),
                    logs: 0,
                })
            }
        }
    }

    /// Walk the folders, all of it over `storage_walk_time` from now.
    async fn measure_folders(&self) -> RpcResult<FolderSizes> {
        let until = Instant::now() + self.config.storage_walk_time;
        let worktrees = automation_worktrees::folders(&self.store)
            .await
            .map_err(store_error)?;
        let caches = self.worktree_caches();
        // Apart, so that many worktrees leave the cache its share of the time.
        let worktrees = blocking(move || {
            automation_worktrees::walk_sizes(&worktrees, usize::MAX, until)
                .into_iter()
                .flatten()
                .fold((0_u64, false), |(bytes, capped), (more, cut)| {
                    (bytes.saturating_add(more), capped || cut)
                })
        });
        let caches = blocking(move || automation_worktrees::walk_size(&caches, usize::MAX, until));
        let (worktrees, caches, kept) = tokio::join!(worktrees, caches, self.retained_bytes(until));
        let (logs, captures) = kept?;
        Ok(FolderSizes {
            worktrees: worktrees?,
            caches: caches?,
            captures,
            logs,
        })
    }

    /// Reclaim, or the result of the one in progress. It goes on when the caller stops waiting.
    pub(crate) async fn storage_reclaim(&self) -> RpcResult<StorageReclaimed> {
        let service = self.clone();
        self.storage_state
            .reclaim
            .run(|| async move { service.reclaim_now().await })
            .await
            .unwrap_or_else(|| Err(ApiError::Internal("Reclaim stopped early".to_owned()).into()))
    }

    /// Refuse while work is active, then run the cleanups, checkpoint and `VACUUM`.
    async fn reclaim_now(&self) -> RpcResult<StorageReclaimed> {
        if self.store.has_active_work().await.map_err(store_error)? {
            return Err(store_error(ot_store::StoreError::Invalid(
                ot_store::RECLAIM_BUSY.to_owned(),
            )));
        }
        self.sweep_deleted_chat_snapshots().await;
        let attachments_deleted = self.sweep_attachments().await.unwrap_or(0);
        let _ = self.sweep_triages(std::time::SystemTime::now()).await;
        let mut done = self.store.reclaim().await.map_err(store_error)?;
        done.attachments_deleted = attachments_deleted as u64;
        Ok(done)
    }

    /// Checkpoint the WAL without blocking writers once a day.
    pub(crate) async fn wal_checkpoint_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(CHECKPOINT_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => {
                    if let Err(err) = self.store.checkpoint_passive().await {
                        tracing::warn!(%err, "the daily WAL checkpoint failed");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }
}
