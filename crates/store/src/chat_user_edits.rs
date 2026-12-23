//! The files the user saved through `chat.files.write` since a thread's last turn started
//! (`chat_user_edits`, migration 0132, plan 01a29eaa decision 12). The next turn start takes them
//! and tells the agent.

use ot_api::domain::{ChatId, CheckoutId, UnixMillis};

use crate::{Store, StoreError};

impl Store {
    /// Remember that the user saved `path` (relative to the checkout) in `checkout`. Saving the
    /// same file again keeps one row.
    pub async fn record_chat_user_edit(
        &self,
        chat: ChatId,
        checkout: CheckoutId,
        path: &str,
    ) -> Result<(), StoreError> {
        let (chat, checkout) = (chat.to_string(), checkout.to_string());
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO chat_user_edits (chat_id, checkout_id, path, edited_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chat_id, checkout_id, path) DO UPDATE SET edited_at = excluded.edited_at",
            chat,
            checkout,
            path,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The chat's recorded user edits, oldest first, read and deleted together so exactly one turn
    /// start gets them.
    pub async fn take_chat_user_edits(
        &self,
        chat: ChatId,
    ) -> Result<Vec<(CheckoutId, String)>, StoreError> {
        let chat = chat.to_string();
        let rows = sqlx::query!(
            r#"DELETE FROM chat_user_edits WHERE chat_id = ?1
               RETURNING checkout_id AS "checkout_id!", path AS "path!", edited_at AS "edited_at!""#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut rows: Vec<_> = rows
            .into_iter()
            .map(|row| {
                let id = row.checkout_id.parse().map_err(StoreError::corrupt)?;
                Ok((row.edited_at, id, row.path))
            })
            .collect::<Result<_, StoreError>>()?;
        rows.sort_by(|a, b| (a.0, &a.2).cmp(&(b.0, &b.2)));
        Ok(rows.into_iter().map(|(_, id, path)| (id, path)).collect())
    }
}
