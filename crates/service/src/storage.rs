//! `storage.usage` and `storage.reclaim` (OT plan 01a2a1c2), and the daily WAL checkpoint.

use std::time::Duration;

use ot_api::{StorageReclaimed, StorageUsage};
use ot_chat::automation_worktrees;
use ot_git::Git;
use tokio::sync::watch;

use crate::Service;
use crate::rpc::store_error;
use jsonrpsee::core::RpcResult;

/// How often the WAL is checkpointed in the background.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

impl Service {
    pub(crate) async fn storage_usage(&self) -> RpcResult<StorageUsage> {
        let mut usage = self.store.storage_usage().await.map_err(store_error)?;
        let list = automation_worktrees::list(&self.store, &Git::new("git"), None)
            .await
            .map_err(store_error)?;
        let ids: Vec<_> = list.iter().map(|w| w.checkout_id).collect();
        let sizes = automation_worktrees::sizes(&self.store, &ids)
            .await
            .map_err(store_error)?;
        let summary = ot_api::summarize_automation_worktrees(&list, &sizes);
        usage.worktree_bytes = summary.size_bytes;
        usage.worktrees_capped = summary.size_is_lower_bound;
        let caches = self.worktree_caches();
        usage.worktree_cache_bytes =
            tokio::task::spawn_blocking(move || ot_git::worktree_caches_size(&caches))
                .await
                .unwrap_or(0);
        (usage.log_bytes, usage.capture_bytes) = self.retained_bytes().await?;
        usage.retention = Some(self.storage_retention().await?);
        Ok(usage)
    }

    /// Refuse while work is active, then run the cleanups, checkpoint and `VACUUM`.
    pub(crate) async fn storage_reclaim(&self) -> RpcResult<StorageReclaimed> {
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
