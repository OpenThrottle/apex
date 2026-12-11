//! The `visuals` table (plan 01a2344c): the HTML of visual replies whose local images ot-mcp
//! inlined, keyed by its SHA-256, so the chat can draw it after the files are gone.

use ot_api::domain::UnixMillis;

use crate::{Store, StoreError};

impl Store {
    /// Keep `html` as visual `id` (the SHA-256 of `html`, in hex). The same id again keeps the
    /// first row: the same id is the same HTML.
    pub async fn insert_visual(
        &self,
        id: &str,
        html: &str,
        created_at: UnixMillis,
    ) -> Result<(), StoreError> {
        sqlx::query!(
            "INSERT INTO visuals (id, html, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO NOTHING",
            id,
            html,
            created_at.0,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The HTML of visual `id`, if it was kept.
    pub async fn get_visual(&self, id: &str) -> Result<Option<String>, StoreError> {
        Ok(
            sqlx::query_scalar!("SELECT html FROM visuals WHERE id = ?1", id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }
}
