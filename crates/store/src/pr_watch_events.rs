//! What the pull request watch has seen on a pull request (`pr_watch_events`, migration 0138;
//! OT plan 01a2a1b0), so a failed check, a review or a conflict is acted on once, and a thread's
//! "Wake on PR activity" switch (`chat_pr_wake_off`).

use ot_api::domain::{ChatId, UnixMillis};

use crate::{Store, StoreError};

/// The key of the row that says the watch has looked at a subject before.
pub const BASELINE_KEY: &str = "baseline";

impl Store {
    /// Whether the watch has looked at `subject` before.
    pub async fn pr_watch_seen(&self, subject: &str) -> Result<bool, StoreError> {
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM pr_watch_events WHERE subject = ?1"#,
            subject
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(found > 0)
    }

    /// Record an event of `subject`. Returns whether it is new: an event recorded before is left
    /// as it was and returns `false`.
    pub async fn record_pr_watch_event(
        &self,
        subject: &str,
        key: &str,
        kind: &str,
        silent: bool,
        at: UnixMillis,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "INSERT OR IGNORE INTO pr_watch_events (subject, key, kind, silent, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            subject,
            key,
            kind,
            silent,
            at.0,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Mark an event as having sent its thread a message.
    pub async fn mark_pr_watch_woke(&self, subject: &str, key: &str) -> Result<(), StoreError> {
        sqlx::query!(
            "UPDATE pr_watch_events SET woke = 1 WHERE subject = ?1 AND key = ?2",
            subject,
            key
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The keys of `subject`'s events that woke its thread, oldest first.
    pub async fn pr_watch_woken(&self, subject: &str) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query_scalar!(
            r#"SELECT key AS "key!" FROM pr_watch_events
               WHERE subject = ?1 AND woke = 1 ORDER BY at, key"#,
            subject
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Whether `chat_id` wakes on its pull requests' activity. On unless switched off.
    pub async fn chat_wake_on_pr(&self, chat_id: ChatId) -> Result<bool, StoreError> {
        let id = chat_id.to_string();
        let off = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM chat_pr_wake_off WHERE chat_id = ?1"#,
            id
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(off == 0)
    }

    /// Switch "Wake on PR activity" on or off for a thread.
    pub async fn set_chat_wake_on_pr(&self, chat_id: ChatId, on: bool) -> Result<(), StoreError> {
        let id = chat_id.to_string();
        if on {
            sqlx::query!("DELETE FROM chat_pr_wake_off WHERE chat_id = ?1", id)
                .execute(&self.pool)
                .await?;
        } else {
            sqlx::query!(
                "INSERT OR IGNORE INTO chat_pr_wake_off (chat_id) VALUES (?1)",
                id
            )
            .execute(&self.pool)
            .await?;
        }
        self.publish_chat_changed(chat_id).await;
        Ok(())
    }
}
