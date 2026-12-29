//! Worktrees made while a message is typed and not taken over by it yet (OT plan 01a2bf4f,
//! decision 13). They are no checkouts: this table is only how a restarted otd finds the ones the
//! last one left behind.

use ot_api::domain::UnixMillis;

use crate::{Store, StoreError};

/// A prepared worktree on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedWorktreeRow {
    pub path: String,
    /// The primary checkout it was made from.
    pub primary_path: String,
    /// Its temporary branch.
    pub branch: String,
}

impl Store {
    /// Note a prepared worktree, before it is made.
    pub async fn add_prepared_worktree(&self, row: &PreparedWorktreeRow) -> Result<(), StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO prepared_worktrees (path, primary_path, branch, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            row.path,
            row.primary_path,
            row.branch,
            now,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Forget a prepared worktree that was taken over or deleted.
    pub async fn forget_prepared_worktree(&self, path: &str) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query!("DELETE FROM prepared_worktrees WHERE path = ?1", path)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every prepared worktree noted, oldest first.
    pub async fn prepared_worktrees(&self) -> Result<Vec<PreparedWorktreeRow>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        Ok(sqlx::query_as!(
            PreparedWorktreeRow,
            "SELECT path, primary_path, branch FROM prepared_worktrees ORDER BY created_at, path",
        )
        .fetch_all(&mut *conn)
        .await?)
    }
}
