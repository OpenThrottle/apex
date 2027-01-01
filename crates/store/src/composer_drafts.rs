//! The `composer_drafts` table (plan 01a29437): one row per unsent composer draft, and
//! `composer_stashes`, the drafts put away.

use ot_api::domain::{ComposerStashId, RepositoryId, UnixMillis};
use ot_api::{ComposerDraftItem, ComposerDraftTarget, ComposerStashContent, MAX_COMPOSER_STASHES};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// A saved draft as the table holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredDraft {
    pub text: String,
    pub items: Vec<ComposerDraftItem>,
    /// A new thread's worktree choice ([`ot_api::ComposerDraft::worktree`]).
    pub worktree: Option<Vec<RepositoryId>>,
}

/// A stashed draft as the table holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredStash {
    pub id: ComposerStashId,
    pub content: ComposerStashContent,
    pub stashed_at: UnixMillis,
}

fn stored(id: &str, text: String, items: &str, at: i64) -> Result<StoredStash, StoreError> {
    Ok(StoredStash {
        id: id.parse().map_err(StoreError::corrupt)?,
        content: ComposerStashContent {
            text,
            items: serde_json::from_str(items).map_err(StoreError::corrupt)?,
        },
        stashed_at: UnixMillis(at),
    })
}

/// Insert a stash unless the table is full.
pub(crate) async fn insert_stash(
    conn: &mut SqliteConnection,
    content: &ComposerStashContent,
    now: UnixMillis,
) -> Result<ComposerStashId, StoreError> {
    let stash = ComposerStashId::new_v7();
    let id = stash.to_string();
    let items = serde_json::to_string(&content.items).map_err(StoreError::corrupt)?;
    let max = i64::try_from(MAX_COMPOSER_STASHES).map_err(StoreError::corrupt)?;
    let done = sqlx::query!(
        "INSERT INTO composer_stashes (id, text, items, stashed_at)
         SELECT ?1, ?2, ?3, ?4 WHERE (SELECT COUNT(*) FROM composer_stashes) < ?5",
        id,
        content.text,
        items,
        now.0,
        max,
    )
    .execute(conn)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::Invalid(format!(
            "You have {MAX_COMPOSER_STASHES} stashes. Delete one to stash this draft."
        )));
    }
    Ok(stash)
}

fn key(target: ComposerDraftTarget) -> String {
    match target {
        ComposerDraftTarget::Chat { chat_id } => format!("chat:{chat_id}"),
        ComposerDraftTarget::New {
            plan_id: Some(plan_id),
        } => format!("plan:{plan_id}"),
        ComposerDraftTarget::New { plan_id: None } => "new".to_owned(),
        ComposerDraftTarget::Link { slot } => format!("link:{slot}"),
    }
}

impl Store {
    /// The saved draft of `target`.
    pub async fn get_composer_draft(
        &self,
        target: ComposerDraftTarget,
    ) -> Result<Option<StoredDraft>, StoreError> {
        let key = key(target);
        sqlx::query!(
            "SELECT text, items, worktree FROM composer_drafts WHERE key = ?1",
            key
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| {
            Ok(StoredDraft {
                text: row.text,
                items: serde_json::from_str(&row.items).map_err(StoreError::corrupt)?,
                worktree: row
                    .worktree
                    .map(|ids| serde_json::from_str(&ids).map_err(StoreError::corrupt))
                    .transpose()?,
            })
        })
        .transpose()
    }

    /// Keep the draft of `target`, replacing the last one; an empty one deletes the row. Fails
    /// with `NotFound` when the chat or plan does not exist.
    pub async fn save_composer_draft(
        &self,
        target: ComposerDraftTarget,
        text: &str,
        items: &[ComposerDraftItem],
        worktree: Option<&[RepositoryId]>,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let key = key(target);
        if text.is_empty() && items.is_empty() && worktree.is_none() {
            sqlx::query!("DELETE FROM composer_drafts WHERE key = ?1", key)
                .execute(&self.pool)
                .await?;
            return Ok(());
        }
        let (chat_id, plan_id) = match target {
            ComposerDraftTarget::Chat { chat_id } => (Some(chat_id.to_string()), None),
            ComposerDraftTarget::New { plan_id } => (None, plan_id.map(|id| id.to_string())),
            ComposerDraftTarget::Link { .. } => (None, None),
        };
        let missing = if chat_id.is_some() { "chat" } else { "plan" };
        let mut items = serde_json::to_value(items).map_err(StoreError::corrupt)?;
        let mut text = std::borrow::Cow::Borrowed(text);
        if let ComposerDraftTarget::Chat { chat_id } = target
            && let Some(scrubber) = self.secrets.scrubber(chat_id)
        {
            scrubber.payload(&mut items);
            text = scrubber.text(&text).into_owned().into();
        }
        let text = text.as_ref();
        let items = items.to_string();
        let worktree = worktree
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        sqlx::query!(
            "INSERT INTO composer_drafts (key, chat_id, plan_id, text, items, worktree, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (key)
             DO UPDATE SET text = ?4, items = ?5, worktree = ?6, updated_at = ?7",
            key,
            chat_id,
            plan_id,
            text,
            items,
            worktree,
            now.0,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, missing))?;
        Ok(())
    }

    /// The stashed drafts, newest first.
    pub async fn list_composer_stashes(&self) -> Result<Vec<StoredStash>, StoreError> {
        sqlx::query!(
            "SELECT id, text, items, stashed_at FROM composer_stashes
             ORDER BY stashed_at DESC, id DESC"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| stored(&row.id, row.text, &row.items, row.stashed_at))
        .collect()
    }

    /// Stash a draft. Fails with `Invalid` when the most are kept already.
    pub async fn add_composer_stash(
        &self,
        content: &ComposerStashContent,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        insert_stash(&mut tx, content, now).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Remove stash `id` and return it, stashing `replacement` in its place. All or nothing.
    pub async fn take_composer_stash(
        &self,
        id: ComposerStashId,
        replacement: Option<&ComposerStashContent>,
        now: UnixMillis,
    ) -> Result<StoredStash, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let row = sqlx::query!(
            r#"DELETE FROM composer_stashes WHERE id = ?1
               RETURNING id AS "id!", text AS "text!", items AS "items!",
                         stashed_at AS "stashed_at!""#,
            id
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("stash"))?;
        if let Some(replacement) = replacement {
            insert_stash(&mut tx, replacement, now).await?;
        }
        let taken = stored(&row.id, row.text, &row.items, row.stashed_at)?;
        tx.commit().await?;
        Ok(taken)
    }

    pub async fn delete_composer_stash(&self, id: ComposerStashId) -> Result<(), StoreError> {
        let id = id.to_string();
        sqlx::query!("DELETE FROM composer_stashes WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
