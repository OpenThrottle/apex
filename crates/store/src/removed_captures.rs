//! The captures the retention setting deleted (OT plan 01a2bf4f, decision 16), so a thread that links
//! to one can say so.

use std::collections::BTreeSet;

use ot_api::domain::{ChatId, UnixMillis};

use crate::{Store, StoreError};

impl Store {
    /// Remember that the captures at `paths`, recorded in `chat_id`, are deleted, and tell every
    /// client that it and each chat whose messages name one changed. A chat that is no longer stored has no transcript to say it in.
    pub async fn record_removed_captures(
        &self,
        chat_id: ChatId,
        paths: &[String],
    ) -> Result<(), StoreError> {
        let chat = chat_id.to_string();
        let now = UnixMillis::now().0;
        let mut changed = BTreeSet::from([chat_id]);
        let mut tx = self.pool.begin().await?;
        for path in paths {
            sqlx::query!(
                "INSERT INTO removed_captures (path, chat_id, removed_at)
                 SELECT ?1, id, ?3 FROM chats WHERE id = ?2
                 ON CONFLICT (path) DO NOTHING",
                path,
                chat,
                now,
            )
            .execute(&mut *tx)
            .await?;
            let naming = sqlx::query_scalar!(
                "SELECT DISTINCT chat_id FROM chat_turns WHERE instr(prompt, ?1) > 0",
                path,
            )
            .fetch_all(&mut *tx)
            .await?;
            for chat in naming {
                changed.insert(chat.parse().map_err(StoreError::corrupt)?);
            }
        }
        tx.commit().await?;
        for chat in changed {
            self.publish_chat_changed(chat).await;
        }
        Ok(())
    }

    /// The paths of the deleted captures a chat may link to: its own, and any other its messages
    /// name (a fork carries its parent's), oldest first.
    pub async fn removed_captures(&self, chat_id: ChatId) -> Result<Vec<String>, StoreError> {
        let chat = chat_id.to_string();
        Ok(sqlx::query_scalar!(
            "SELECT c.path FROM removed_captures c
             WHERE c.chat_id = ?1
                OR EXISTS (SELECT 1 FROM chat_turns t
                           WHERE t.chat_id = ?1 AND instr(t.prompt, c.path) > 0)
             ORDER BY c.removed_at, c.path",
            chat,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
