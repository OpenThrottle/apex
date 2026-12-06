//! "Looked at" marks on a chat's changed files, and the snapshot of its changes that To review is
//! derived from (migration 0064).
//!
//! A mark is `(chat, checkout, path)` plus the fingerprint of the file's diff the user looked at.
//! The daemon refreshes `chat_review_files`, the files of the chat's merge-base diff with their
//! current fingerprints, when a turn ends and whenever the changes are read
//! ([`Store::replace_chat_review_files`]). A file whose current fingerprint differs from its mark's
//! has changed again, so it counts as not looked at; a mark for a file the diff no longer holds is
//! dropped by the same refresh.

use std::collections::HashMap;

use ot_api::domain::{ChatId, CheckoutId, UnixMillis};

use crate::{Store, StoreError};

impl Store {
    /// Mark `path` of the chat's `checkout_id` looked at, at the version `fingerprint` names. Marking
    /// again replaces the earlier mark.
    pub async fn mark_chat_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: &str,
        fingerprint: &str,
    ) -> Result<(), StoreError> {
        let (chat, checkout) = (chat_id.to_string(), checkout_id.to_string());
        let now = UnixMillis::now().0;
        let marked = sqlx::query!(
            "INSERT INTO chat_file_marks (chat_id, checkout_id, path, fingerprint, marked_at)
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM chats WHERE id = ?1)
             ON CONFLICT (chat_id, checkout_id, path)
             DO UPDATE SET fingerprint = excluded.fingerprint, marked_at = excluded.marked_at",
            chat,
            checkout,
            path,
            fingerprint,
            now,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if marked == 0 {
            return Err(StoreError::NotFound("chat"));
        }
        self.publish_chat_changed(chat_id).await;
        Ok(())
    }

    /// Remove the mark on `path`. Unmarking a file that has none changes nothing.
    pub async fn unmark_chat_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: &str,
    ) -> Result<(), StoreError> {
        let (chat, checkout) = (chat_id.to_string(), checkout_id.to_string());
        let removed = sqlx::query!(
            "DELETE FROM chat_file_marks WHERE chat_id = ?1 AND checkout_id = ?2 AND path = ?3",
            chat,
            checkout,
            path,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if removed > 0 {
            self.publish_chat_changed(chat_id).await;
        }
        Ok(())
    }

    /// Every mark the chat has: the fingerprint it was made at, by checkout and path.
    pub async fn chat_file_marks(
        &self,
        chat_id: ChatId,
    ) -> Result<HashMap<(CheckoutId, String), String>, StoreError> {
        let chat = chat_id.to_string();
        sqlx::query!(
            r#"SELECT checkout_id AS "checkout_id!", path AS "path!", fingerprint AS "fingerprint!",
                      marked_at AS "marked_at!: i64"
               FROM chat_file_marks WHERE chat_id = ?1"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                (
                    row.checkout_id.parse().map_err(StoreError::corrupt)?,
                    row.path,
                ),
                row.fingerprint,
            ))
        })
        .collect()
    }

    /// Record what the chat's merge-base diff holds in one checkout now: `files` are its changed
    /// paths with their fingerprints. Marks of paths no longer in the diff are dropped. Publishes
    /// the chat as changed only when its count of files not looked at changed, so the To review
    /// group follows without a row refresh on every read.
    pub async fn replace_chat_review_files(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        files: &[(String, String)],
    ) -> Result<(), StoreError> {
        let (chat, checkout) = (chat_id.to_string(), checkout_id.to_string());
        let mut tx = self.pool.begin().await?;
        let before = unreviewed_in(&mut tx, &chat).await?;
        sqlx::query!(
            "DELETE FROM chat_review_files WHERE chat_id = ?1 AND checkout_id = ?2",
            chat,
            checkout,
        )
        .execute(&mut *tx)
        .await?;
        for (path, fingerprint) in files {
            sqlx::query!(
                "INSERT INTO chat_review_files (chat_id, checkout_id, path, fingerprint)
                 SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM chats WHERE id = ?1)",
                chat,
                checkout,
                path,
                fingerprint,
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query!(
            "DELETE FROM chat_file_marks WHERE chat_id = ?1 AND checkout_id = ?2
               AND path NOT IN (SELECT path FROM chat_review_files
                                WHERE chat_id = ?1 AND checkout_id = ?2)",
            chat,
            checkout,
        )
        .execute(&mut *tx)
        .await?;
        let after = unreviewed_in(&mut tx, &chat).await?;
        tx.commit().await?;
        if before != after {
            self.publish_chat_changed(chat_id).await;
        }
        Ok(())
    }

    /// How many changed files of each chat in `chat_ids_json` (a JSON array of ids) the user has not
    /// looked at.
    pub(crate) async fn unreviewed_counts(
        &self,
        chat_ids_json: &str,
    ) -> Result<HashMap<ChatId, u32>, StoreError> {
        sqlx::query!(
            r#"SELECT chat_id AS "chat_id!", COUNT(*) AS "n!: i64"
               FROM chat_unreviewed_files
               WHERE chat_id IN (SELECT value FROM json_each(?1))
               GROUP BY chat_id"#,
            chat_ids_json,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                row.chat_id.parse().map_err(StoreError::corrupt)?,
                u32::try_from(row.n).map_err(StoreError::corrupt)?,
            ))
        })
        .collect()
    }
}

async fn unreviewed_in(conn: &mut sqlx::SqliteConnection, chat: &str) -> Result<i64, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "n!: i64" FROM chat_unreviewed_files WHERE chat_id = ?1"#,
        chat,
    )
    .fetch_one(conn)
    .await?)
}
