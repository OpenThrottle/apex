//! Repositories added to a running chat thread and not yet applied (`chat_pending_repositories`,
//! migration 0051; OT plan a2a61f62, decision 11).
//!
//! `chat.addRepositories` leaves a row per repository, whether or not a turn is running. The next
//! turn start reads them, makes the worktrees and calls [`Store::apply_pending_repositories`],
//! which writes the grown targets and clears the rows it handled in one transaction, so a daemon
//! that stops in between leaves the rows for the next start. Rows are `Chat.pending_repository_ids`.

use ot_api::domain::{Chat, ChatId, ChatTurn, ChatTurnId, CheckoutId, RepositoryId, UnixMillis};
use sqlx::SqliteConnection;

use crate::chat_hub::KIND_TURN_UPDATED;
use crate::chats::{finish_chat_update, get_chat_in, get_turn_in, turn_event_in};
use crate::{Store, StoreError};

/// A repository waiting to join a chat's thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRepository {
    pub repository_id: RepositoryId,
    /// The branch or ref its worktree starts from; `None` is the repository's default branch.
    pub base: Option<String>,
}

/// A chat's pending repositories, oldest first.
pub(crate) async fn pending_ids_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<Vec<RepositoryId>, StoreError> {
    sqlx::query_scalar!(
        r#"SELECT repository_id AS "repository_id!"
           FROM chat_pending_repositories WHERE chat_id = ?1
           ORDER BY created_at, repository_id"#,
        chat_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|id| id.parse().map_err(StoreError::corrupt))
    .collect()
}

/// The pending repositories of every chat in `chat_ids_json` (a JSON array of ids).
pub(crate) async fn pending_ids_of(
    conn: &mut SqliteConnection,
    chat_ids_json: &str,
) -> Result<Vec<(String, RepositoryId)>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT chat_id AS "chat_id!", repository_id AS "repository_id!"
           FROM chat_pending_repositories
           WHERE chat_id IN (SELECT value FROM json_each(?1))
           ORDER BY created_at, repository_id"#,
        chat_ids_json,
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let id = row.repository_id.parse().map_err(StoreError::corrupt)?;
            Ok((row.chat_id, id))
        })
        .collect()
}

impl Store {
    /// The repositories waiting to join the chat's thread, oldest first, with their bases.
    pub async fn chat_pending_repositories(
        &self,
        chat_id: ChatId,
    ) -> Result<Vec<PendingRepository>, StoreError> {
        let chat = chat_id.to_string();
        let rows = sqlx::query!(
            r#"SELECT repository_id AS "repository_id!", base
               FROM chat_pending_repositories WHERE chat_id = ?1
               ORDER BY created_at, repository_id"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(PendingRepository {
                    repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
                    base: row.base,
                })
            })
            .collect()
    }

    /// Queue `repository_id` to join the chat's thread at its next turn. Idempotent: one already
    /// pending keeps its place and base. Publishes the chat as changed.
    ///
    /// # Errors
    /// `NotFound` for an unknown chat or repository.
    pub async fn add_chat_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        base: Option<&str>,
    ) -> Result<Chat, StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        if get_chat_in(&mut tx, &chat).await?.is_none() {
            return Err(StoreError::NotFound("chat"));
        }
        let known = sqlx::query_scalar!("SELECT 1 FROM repositories WHERE id = ?1", repository)
            .fetch_optional(&mut *tx)
            .await?;
        if known.is_none() {
            return Err(StoreError::NotFound("repository"));
        }
        sqlx::query!(
            "INSERT INTO chat_pending_repositories (chat_id, repository_id, base, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chat_id, repository_id) DO NOTHING",
            chat,
            repository,
            base,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let stored = get_chat_in(&mut tx, &chat)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        self.publish_chat_changed(chat_id).await;
        Ok(stored)
    }

    /// Undo a queued addition before it applies. Removing one that is not pending is a no-op.
    ///
    /// # Errors
    /// `NotFound` for an unknown chat.
    pub async fn remove_chat_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> Result<Chat, StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        let mut conn = self.pool.acquire().await?;
        let removed = sqlx::query!(
            "DELETE FROM chat_pending_repositories WHERE chat_id = ?1 AND repository_id = ?2",
            chat,
            repository,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        let stored = get_chat_in(&mut conn, &chat)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        drop(conn);
        if removed > 0 {
            self.publish_chat_changed(chat_id).await;
        }
        Ok(stored)
    }

    /// The turn-start step that takes the queue: write the turn's and the chat's grown targets and
    /// clear the `handled` repositories' rows (those that got a worktree and those that failed),
    /// in one transaction. A repository queued meanwhile stays for the next turn.
    ///
    /// # Errors
    /// `NotFound` for an unknown turn or chat.
    pub async fn apply_pending_repositories(
        &self,
        turn_id: ChatTurnId,
        turn_targets: &[CheckoutId],
        chat_targets: &[CheckoutId],
        handled: &[RepositoryId],
    ) -> Result<ChatTurn, StoreError> {
        let id = turn_id.to_string();
        let turn_json = serde_json::to_string(turn_targets).map_err(StoreError::corrupt)?;
        let chat_json = serde_json::to_string(chat_targets).map_err(StoreError::corrupt)?;
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE chat_turns SET targets = ?2 WHERE id = ?1",
            id,
            turn_json
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("turn"));
        }
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let chat = turn.chat_id.to_string();
        let changed = sqlx::query!(
            "UPDATE chats SET targets = ?2 WHERE id = ?1",
            chat,
            chat_json
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        finish_chat_update(&mut tx, &chat, changed).await?;
        for repository in handled {
            let repository = repository.to_string();
            sqlx::query!(
                "DELETE FROM chat_pending_repositories WHERE chat_id = ?1 AND repository_id = ?2",
                chat,
                repository,
            )
            .execute(&mut *tx)
            .await?;
        }
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        self.publish_chat_changed(turn.chat_id).await;
        Ok(turn)
    }
}
