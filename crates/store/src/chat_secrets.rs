//! `chat_secret_files` (plan 01a2c5bb): which secrets otd keeps in private files for a thread. The
//! files are `ot-chat`'s (`SecretFiles`), and the values are never here: only in the files, and in
//! [`LiveSecrets`].

use std::sync::Arc;

use ot_api::domain::{ChatId, ChatSecretFile, ChatSecretId, UnixMillis};
use sqlx::SqliteConnection;

use crate::{LiveSecrets, Scrubber, Store, StoreError};

/// The private files a thread has or had, for the copies of its history that other threads get: a
/// fork, or the thread it continues as on another machine. Those are to ask for a secret
/// themselves, so their agents are not told where the files are.
pub(crate) struct SecretPaths(Vec<(String, String)>);

impl SecretPaths {
    /// The files of `chat`. Those already deleted count too: a later one of that name has the same path.
    pub(crate) async fn of(conn: &mut SqliteConnection, chat: &str) -> Result<Self, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT DISTINCT name AS "name!", path AS "path!"
               FROM chat_secret_files WHERE chat_id = ?1 ORDER BY LENGTH(path) DESC"#,
            chat,
        )
        .fetch_all(conn)
        .await?;
        let files = rows.into_iter();
        Ok(Self(files.map(|row| (row.path, row.name)).collect()))
    }

    /// `text` with a note in place of each path.
    pub(crate) fn hide(&self, text: &mut String) {
        for (path, name) in &self.0 {
            if text.contains(path.as_str()) {
                *text = text.replace(
                    path.as_str(),
                    &format!("(not in this thread: ask for {name})"),
                );
            }
        }
    }

    /// Every text in `value`, [`Self::hide`] applied.
    pub(crate) fn hide_in(&self, value: &mut serde_json::Value) {
        if self.0.is_empty() {
            return;
        }
        match value {
            serde_json::Value::String(text) => self.hide(text),
            serde_json::Value::Array(items) => items.iter_mut().for_each(|item| self.hide_in(item)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|item| self.hide_in(item)),
            _ => {}
        }
    }
}

struct Row {
    id: String,
    chat_id: String,
    name: String,
    path: String,
    created_at: i64,
    expires_at: i64,
    removed_at: Option<i64>,
}

impl TryFrom<Row> for ChatSecretFile {
    type Error = StoreError;

    fn try_from(row: Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            path: row.path,
            created_at: UnixMillis(row.created_at),
            expires_at: UnixMillis(row.expires_at),
            removed_at: row.removed_at.map(UnixMillis),
        })
    }
}

impl Store {
    /// The values this store keeps out of what it writes and publishes.
    #[must_use]
    pub const fn live_secrets(&self) -> &LiveSecrets {
        &self.secrets
    }

    /// Share `secrets` with whoever else keeps them out of what it writes (otd's log). Call it
    /// before the store is cloned.
    #[must_use]
    pub fn with_live_secrets(mut self, secrets: LiveSecrets) -> Self {
        self.secrets = secrets;
        self
    }

    /// What removes the live secrets of `chat` from a text; `None` when it has none.
    #[must_use]
    pub fn chat_scrubber(&self, chat: ChatId) -> Option<Arc<Scrubber>> {
        self.secrets.scrubber(chat)
    }

    /// Woken after every chat write while there are live secrets, so whoever deletes their files
    /// sees an archived or deleted thread, and a turn that ended, at once.
    #[must_use]
    pub fn secrets_wake(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.secrets_wake)
    }

    /// Record a secret's file, closing the row of the one of the same name it replaced; returns
    /// that one's id. Refused when the chat is unknown, archived or deleted.
    pub async fn add_chat_secret_file(
        &self,
        file: &ChatSecretFile,
    ) -> Result<Option<ChatSecretId>, StoreError> {
        let id = file.id.to_string();
        let chat = file.chat_id.to_string();
        let mut tx = self.begin().await?;
        let open = sqlx::query_scalar!(
            r#"SELECT (archived_at IS NULL AND deleted_at IS NULL) AS "open!: bool"
               FROM chats WHERE id = ?1"#,
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?;
        match open {
            None => return Err(StoreError::NotFound("chat")),
            Some(false) => {
                return Err(StoreError::Invalid(
                    "the chat is archived or deleted".to_owned(),
                ));
            }
            Some(true) => {}
        }
        let replaced = sqlx::query_scalar!(
            r#"UPDATE chat_secret_files SET removed_at = ?3
               WHERE chat_id = ?1 AND name = ?2 AND removed_at IS NULL
               RETURNING id AS "id!""#,
            chat,
            file.name,
            file.created_at.0,
        )
        .fetch_optional(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO chat_secret_files (id, chat_id, name, path, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            id,
            chat,
            file.name,
            file.path,
            file.created_at.0,
            file.expires_at.0,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.publish_chat_changed(file.chat_id).await;
        replaced
            .map(|id| id.parse().map_err(StoreError::corrupt))
            .transpose()
    }

    /// One secret's file, removed or not.
    pub async fn chat_secret_file(
        &self,
        id: ChatSecretId,
    ) -> Result<Option<ChatSecretFile>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            Row,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", name AS "name!", path AS "path!",
                      created_at AS "created_at!", expires_at AS "expires_at!", removed_at
               FROM chat_secret_files WHERE id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(ChatSecretFile::try_from)
        .transpose()
    }

    /// The secrets of `chat` that have a file now, oldest first.
    pub async fn chat_secret_files(&self, chat: ChatId) -> Result<Vec<ChatSecretFile>, StoreError> {
        let chat = chat.to_string();
        sqlx::query_as!(
            Row,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", name AS "name!", path AS "path!",
                      created_at AS "created_at!", expires_at AS "expires_at!", removed_at
               FROM chat_secret_files WHERE chat_id = ?1 AND removed_at IS NULL
               ORDER BY created_at, id"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(ChatSecretFile::try_from)
        .collect()
    }

    /// The secrets that have a file now, each with whether its thread is archived or deleted.
    pub async fn live_chat_secret_files(&self) -> Result<Vec<(ChatSecretFile, bool)>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT f.id AS "id!", f.chat_id AS "chat_id!", f.name AS "name!", f.path AS "path!",
                      f.created_at AS "created_at!", f.expires_at AS "expires_at!",
                      (c.archived_at IS NOT NULL OR c.deleted_at IS NOT NULL) AS "closed!: bool"
               FROM chat_secret_files f JOIN chats c ON c.id = f.chat_id
               WHERE f.removed_at IS NULL
               ORDER BY f.created_at, f.id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let file = ChatSecretFile::try_from(Row {
                    id: row.id,
                    chat_id: row.chat_id,
                    name: row.name,
                    path: row.path,
                    created_at: row.created_at,
                    expires_at: row.expires_at,
                    removed_at: None,
                })?;
                Ok((file, row.closed))
            })
            .collect()
    }

    /// The file of `id` is deleted. The first time stays.
    pub async fn close_chat_secret_file(
        &self,
        id: ChatSecretId,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let closed = sqlx::query_scalar!(
            r#"UPDATE chat_secret_files SET removed_at = ?2 WHERE id = ?1 AND removed_at IS NULL
               RETURNING chat_id AS "chat_id!""#,
            id,
            now.0,
        )
        .fetch_optional(&self.pool)
        .await?;
        if let Some(chat) = closed {
            self.publish_chat_changed(chat.parse().map_err(StoreError::corrupt)?)
                .await;
        }
        Ok(())
    }

    /// The threads whose agents can know what `chat`'s agent was told: those below it and its forks,
    /// and theirs, each with the thread it comes from.
    pub async fn secret_heirs(&self, chat: ChatId) -> Result<Vec<(ChatId, ChatId)>, StoreError> {
        let chat = chat.to_string();
        let rows = sqlx::query!(
            r#"WITH RECURSIVE heirs (id, source) AS (
                   SELECT id, ?1 FROM chats WHERE parent_chat_id = ?1 OR forked_from_chat_id = ?1
                   UNION
                   SELECT c.id, heirs.id FROM chats c
                   JOIN heirs ON c.parent_chat_id = heirs.id OR c.forked_from_chat_id = heirs.id
               )
               SELECT id AS "id!: String", source AS "source!: String" FROM heirs"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.id.parse().map_err(StoreError::corrupt)?,
                    row.source.parse().map_err(StoreError::corrupt)?,
                ))
            })
            .collect()
    }

    /// Whether an agent that may know `chat`'s secrets is running.
    pub async fn secret_in_use(&self, chat: ChatId) -> Result<bool, StoreError> {
        if self.chat_is_running(chat).await? {
            return Ok(true);
        }
        for (heir, _) in self.secret_heirs(chat).await? {
            if self.chat_is_running(heir).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
