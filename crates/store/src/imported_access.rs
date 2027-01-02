//! The one-time raise of imported threads to the default permission mode (`one_time_updates`,
//! migration 0183).

use ot_api::domain::{ChatAccess, RepositoryId, UnixMillis};

use crate::{Store, StoreError};

/// The row of `one_time_updates` that says the raise was made.
const NAME: &str = "imported_chat_access";

impl Store {
    /// Give each imported thread that is still Supervised, resumable, and has run no turn in apex
    /// (it has the turns the import wrote and no other) the mode `access` answers for its driver
    /// and repository. Made once: later calls change nothing and return `None`. Otherwise the
    /// number of threads raised.
    pub async fn raise_imported_access(
        &self,
        access: impl Fn(&str, RepositoryId) -> Option<ChatAccess>,
    ) -> Result<Option<u64>, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let now = UnixMillis::now().0;
        let first = sqlx::query!(
            "INSERT OR IGNORE INTO one_time_updates (name, at) VALUES (?1, ?2)",
            NAME,
            now
        )
        .execute(&mut *tx)
        .await?;
        if first.rows_affected() == 0 {
            return Ok(None);
        }
        let supervised = ChatAccess::Supervised.as_str();
        let rows = sqlx::query!(
            r#"SELECT c.id AS "id!", c.driver AS "driver!", k.repository_id AS "repository_id!"
               FROM chats c
               JOIN repository_checkouts k ON k.id = json_extract(c.targets, '$[0]')
               WHERE c.imported_driver IS NOT NULL AND c.import_history_reason IS NULL
                 AND c.access = ?1
                 AND c.import_turn_count =
                     (SELECT count(*) FROM chat_turns t WHERE t.chat_id = c.id)
                 AND NOT EXISTS (SELECT 1 FROM chat_turns t
                                 WHERE t.chat_id = c.id AND t.job_id IS NOT NULL)"#,
            supervised
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut raised = 0;
        for row in rows {
            let repository = row.repository_id.parse().map_err(StoreError::corrupt)?;
            let Some(wanted) = access(&row.driver, repository) else {
                continue;
            };
            if wanted == ChatAccess::Supervised {
                continue;
            }
            let wanted = wanted.as_str();
            sqlx::query!("UPDATE chats SET access = ?2 WHERE id = ?1", row.id, wanted)
                .execute(&mut *tx)
                .await?;
            raised += 1;
        }
        tx.commit().await?;
        Ok(Some(raised))
    }
}
