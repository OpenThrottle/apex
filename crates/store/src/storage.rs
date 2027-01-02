//! The database file's size and Reclaim: prune, checkpoint the WAL and `VACUUM`
//! (`storage.usage`, `storage.reclaim`, OT plan 01a2a1c2).

use std::path::PathBuf;

use ot_api::{StorageReclaimed, StorageUsage};
use sqlx::Row;

use crate::events::EVENT_RETENTION_DAYS;
use crate::{Store, StoreError};

/// Why Reclaim will not run: `VACUUM` holds the write lock for its whole run.
pub const RECLAIM_BUSY: &str = "a chat turn or plan run is active: Reclaim needs the database to itself, so wait for it to finish";

impl Store {
    /// The database file's path, as SQLite reports it; `None` for an in-memory database.
    async fn database_file(&self) -> Result<Option<PathBuf>, StoreError> {
        let rows = sqlx::query("PRAGMA database_list")
            .fetch_all(&self.pool)
            .await?;
        for row in rows {
            let name: String = row.try_get("name")?;
            let file: String = row.try_get("file")?;
            if name == "main" && !file.is_empty() {
                return Ok(Some(PathBuf::from(file)));
            }
        }
        Ok(None)
    }

    async fn pragma_u64(&self, pragma: &'static str) -> Result<u64, StoreError> {
        let value: i64 = sqlx::query_scalar(pragma).fetch_one(&self.pool).await?;
        Ok(u64::try_from(value).unwrap_or(0))
    }

    /// The database, its WAL, its free pages, the snapshot rows and the attachments' files. The
    /// sizes of the worktrees, logs and captures are the service's to measure; they are 0 here.
    pub async fn storage_usage(&self) -> Result<StorageUsage, StoreError> {
        let page_size = self.pragma_u64("PRAGMA page_size").await?;
        let free_pages = self.pragma_u64("PRAGMA freelist_count").await?;
        let (database_bytes, wal_bytes) = match self.database_file().await? {
            Some(path) => {
                let mut wal = path.clone().into_os_string();
                wal.push("-wal");
                let size = |p: &std::path::Path| std::fs::metadata(p).map_or(0, |m| m.len());
                (size(&path), size(std::path::Path::new(&wal)))
            }
            None => (self.pragma_u64("PRAGMA page_count").await? * page_size, 0),
        };
        let (snapshot_count, snapshot_bytes): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),
                    COALESCE(SUM(length(turn_id) + length(chat_id) + COALESCE(length(checkout_id), 0)
                        + length(repository_id) + length(path) + length(ref_name)
                        + length(commit_sha) + COALESCE(length(head_sha), 0)
                        + COALESCE(length(branch), 0) + 8), 0)
             FROM chat_turn_snapshots",
        )
        .fetch_one(&self.pool)
        .await?;
        let attachment_bytes: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(byte_size), 0) FROM attachments")
                .fetch_one(&self.pool)
                .await?;
        Ok(StorageUsage {
            database_bytes,
            wal_bytes,
            free_bytes: free_pages.saturating_mul(page_size),
            snapshot_bytes: u64::try_from(snapshot_bytes).unwrap_or(0),
            snapshot_count: u64::try_from(snapshot_count).unwrap_or(0),
            attachment_bytes: u64::try_from(attachment_bytes).unwrap_or(0),
            worktree_bytes: 0,
            worktrees_capped: false,
            worktree_cache_bytes: 0,
            worktree_cache_capped: false,
            log_bytes: 0,
            capture_bytes: 0,
            captures_capped: false,
            retention: None,
        })
    }

    /// Whether a chat turn is running or queued on a job, or a plan run is in progress.
    pub async fn has_active_work(&self) -> Result<bool, StoreError> {
        let busy: i64 = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM chat_turns
                            WHERE status = 'RUNNING' OR (status = 'QUEUED' AND job_id IS NOT NULL))
                 OR EXISTS (SELECT 1 FROM plan_runs WHERE status = 'IN_PROGRESS')",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(busy != 0)
    }

    /// Whether a chat turn is running on a chat whose agent is `driver`, or a plan run on it is in
    /// progress: updating that agent's CLI would pull it out from under the run.
    pub async fn has_active_work_for_driver(&self, driver: &str) -> Result<bool, StoreError> {
        let busy: i64 = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM chat_turns t JOIN chats c ON c.id = t.chat_id
                            WHERE c.driver = ?1
                              AND (t.status = 'RUNNING' OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL)))
                 OR EXISTS (SELECT 1 FROM plan_runs WHERE driver = ?1 AND status = 'IN_PROGRESS')",
        )
        .bind(driver)
        .fetch_one(&self.pool)
        .await?;
        Ok(busy != 0)
    }

    /// Checkpoint the WAL without blocking writers (`PASSIVE`); the daily housekeeping.
    pub async fn checkpoint_passive(&self) -> Result<(), StoreError> {
        sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Prune events past their keeping, checkpoint the WAL (`TRUNCATE`) and `VACUUM`, so the file
    /// shrinks. Refused while a turn or run is active. Returns the bytes before and after.
    pub async fn reclaim(&self) -> Result<StorageReclaimed, StoreError> {
        if self.has_active_work().await? {
            return Err(StoreError::Invalid(RECLAIM_BUSY.to_owned()));
        }
        let before = self.storage_usage().await?;
        let events_pruned = self.prune_events(EVENT_RETENTION_DAYS).await?;
        // VACUUM cannot run in a transaction; one connection does both steps.
        let mut conn = self.pool.acquire().await?;
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut *conn)
            .await?;
        sqlx::query("VACUUM").execute(&mut *conn).await?;
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut *conn)
            .await?;
        drop(conn);
        let after = self.storage_usage().await?;
        Ok(StorageReclaimed {
            bytes_before: before.database_bytes + before.wal_bytes,
            bytes_after: after.database_bytes + after.wal_bytes,
            events_pruned,
            attachments_deleted: 0,
        })
    }
}
