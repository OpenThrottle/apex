//! The `attachments` table (plan b8f7f54e): one row per uploaded chat image. The bytes are a file
//! the service writes; this only records where it is and what it holds.

use std::collections::HashMap;

use ot_api::domain::{Attachment, AttachmentId, ChatTurnId, UnixMillis};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// An attachment and the absolute path of its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredAttachment {
    pub attachment: Attachment,
    pub path: String,
}

struct AttachmentRow {
    id: String,
    mime: String,
    byte_size: i64,
    file_name: String,
    path: String,
    created_at: i64,
    turn_id: Option<String>,
}

impl TryFrom<AttachmentRow> for StoredAttachment {
    type Error = StoreError;

    fn try_from(row: AttachmentRow) -> Result<Self, StoreError> {
        Ok(Self {
            attachment: Attachment {
                id: row.id.parse().map_err(StoreError::corrupt)?,
                mime: row.mime.parse().map_err(StoreError::corrupt)?,
                byte_size: u64::try_from(row.byte_size).map_err(StoreError::corrupt)?,
                file_name: row.file_name,
                created_at: UnixMillis(row.created_at),
                turn_id: row
                    .turn_id
                    .map(|id| id.parse())
                    .transpose()
                    .map_err(StoreError::corrupt)?,
            },
            path: row.path,
        })
    }
}

impl Store {
    /// Record an uploaded image whose file is already at `path`.
    pub async fn insert_attachment(
        &self,
        attachment: &Attachment,
        path: &str,
    ) -> Result<(), StoreError> {
        let id = attachment.id.to_string();
        let mime = attachment.mime.as_str();
        let byte_size = i64::try_from(attachment.byte_size).map_err(StoreError::corrupt)?;
        let turn_id = attachment.turn_id.map(|id| id.to_string());
        sqlx::query!(
            "INSERT INTO attachments (id, mime, byte_size, file_name, path, created_at, turn_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            id,
            mime,
            byte_size,
            attachment.file_name,
            path,
            attachment.created_at.0,
            turn_id,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "chat turn"))?;
        Ok(())
    }

    pub async fn get_attachment(
        &self,
        id: AttachmentId,
    ) -> Result<Option<StoredAttachment>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            AttachmentRow,
            "SELECT id, mime, byte_size, file_name, path, created_at, turn_id
             FROM attachments WHERE id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(StoredAttachment::try_from)
        .transpose()
    }

    /// Mark the images as sent by `turn_id`. Fails with `NotFound` when the turn or any of the
    /// images does not exist, `Invalid` when one was already sent by a turn, and changes nothing
    /// then.
    pub async fn attach_to_turn(
        &self,
        ids: &[AttachmentId],
        turn_id: ChatTurnId,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        attach_to_turn_in(&mut tx, ids, &turn_id.to_string()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The images and their files' paths, in the order of `ids`. Fails with `NotFound` when one
    /// is gone.
    pub async fn get_attachments(
        &self,
        ids: &[AttachmentId],
    ) -> Result<Vec<StoredAttachment>, StoreError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(
                self.get_attachment(*id)
                    .await?
                    .ok_or(StoreError::NotFound("attachment"))?,
            );
        }
        Ok(out)
    }

    /// Up to `limit` images no turn, saved composer draft or stash references, created before `before`, oldest first.
    pub async fn unreferenced_attachments(
        &self,
        before: UnixMillis,
        limit: u32,
    ) -> Result<Vec<StoredAttachment>, StoreError> {
        sqlx::query_as!(
            AttachmentRow,
            "SELECT id, mime, byte_size, file_name, path, created_at, turn_id
             FROM attachments WHERE turn_id IS NULL AND created_at < ?1
               AND NOT EXISTS (
                   SELECT 1 FROM composer_drafts d, json_each(d.items) j
                   WHERE json_extract(j.value, '$.attachmentId') = attachments.id
                      OR json_extract(j.value, '$.markup.originalAttachmentId') = attachments.id)
               AND NOT EXISTS (
                   SELECT 1 FROM composer_stashes s, json_each(s.items) j
                   WHERE json_extract(j.value, '$.attachmentId') = attachments.id
                      OR json_extract(j.value, '$.markup.originalAttachmentId') = attachments.id)
             ORDER BY created_at, id LIMIT ?2",
            before.0,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(StoredAttachment::try_from)
        .collect()
    }

    /// Delete an image's row while nothing references it; `false` when it is gone, or was sent or
    /// named by a draft or stash meanwhile.
    pub async fn delete_unreferenced_attachment(
        &self,
        id: AttachmentId,
    ) -> Result<bool, StoreError> {
        let id = id.to_string();
        let done = sqlx::query!(
            "DELETE FROM attachments WHERE id = ?1 AND turn_id IS NULL
               AND NOT EXISTS (
                   SELECT 1 FROM composer_drafts d, json_each(d.items) j
                   WHERE json_extract(j.value, '$.attachmentId') = ?1
                      OR json_extract(j.value, '$.markup.originalAttachmentId') = ?1)
               AND NOT EXISTS (
                   SELECT 1 FROM composer_stashes s, json_each(s.items) j
                   WHERE json_extract(j.value, '$.attachmentId') = ?1
                      OR json_extract(j.value, '$.markup.originalAttachmentId') = ?1)",
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }
}

/// [`Store::attach_to_turn`] on the caller's connection, for a turn written in the same
/// transaction. Refuses an image another turn (or this one) already sent.
pub(crate) async fn attach_to_turn_in(
    conn: &mut SqliteConnection,
    ids: &[AttachmentId],
    turn_id: &str,
) -> Result<(), StoreError> {
    for id in ids {
        let id = id.to_string();
        let done = sqlx::query!(
            "UPDATE attachments SET turn_id = ?2 WHERE id = ?1 AND turn_id IS NULL",
            id,
            turn_id,
        )
        .execute(&mut *conn)
        .await
        .map_err(|err| StoreError::or_missing(err, "chat turn"))?;
        if done.rows_affected() == 0 {
            let exists = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM attachments WHERE id = ?1) AS "exists!: bool""#,
                id,
            )
            .fetch_one(&mut *conn)
            .await?;
            return Err(if exists {
                StoreError::Invalid(format!("attachment {id} was already sent"))
            } else {
                StoreError::NotFound("attachment")
            });
        }
    }
    Ok(())
}

/// Keep the files `ids` with `turn_id` as part of its answer to `request_id`, not of its prompt,
/// and return them in order. Refuses as [`attach_to_turn_in`] does.
pub(crate) async fn attach_to_answer_in(
    conn: &mut SqliteConnection,
    ids: &[AttachmentId],
    turn_id: &str,
    request_id: &str,
) -> Result<Vec<Attachment>, StoreError> {
    attach_to_turn_in(conn, ids, turn_id).await?;
    let mut files = Vec::with_capacity(ids.len());
    for id in ids {
        let id = id.to_string();
        sqlx::query!(
            "UPDATE attachments SET answer_request_id = ?2 WHERE id = ?1",
            id,
            request_id,
        )
        .execute(&mut *conn)
        .await?;
        let row = sqlx::query_as!(
            AttachmentRow,
            "SELECT id, mime, byte_size, file_name, path, created_at, turn_id
             FROM attachments WHERE id = ?1",
            id,
        )
        .fetch_one(&mut *conn)
        .await?;
        files.push(StoredAttachment::try_from(row)?.attachment);
    }
    Ok(files)
}

/// The images each of the turns `turn_ids` sent, oldest first.
pub(crate) async fn turn_attachments_in(
    conn: &mut SqliteConnection,
    turn_ids: &[&str],
) -> Result<HashMap<ChatTurnId, Vec<Attachment>>, StoreError> {
    let mut by_turn: HashMap<ChatTurnId, Vec<Attachment>> = HashMap::new();
    if turn_ids.is_empty() {
        return Ok(by_turn);
    }
    let ids = serde_json::to_string(turn_ids).map_err(StoreError::corrupt)?;
    let rows = sqlx::query_as!(
        AttachmentRow,
        "SELECT id, mime, byte_size, file_name, path, created_at, turn_id
         FROM attachments WHERE turn_id IN (SELECT value FROM json_each(?1))
           AND answer_request_id IS NULL
         ORDER BY created_at, id",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let attachment = StoredAttachment::try_from(row)?.attachment;
        if let Some(turn) = attachment.turn_id {
            by_turn.entry(turn).or_default().push(attachment);
        }
    }
    Ok(by_turn)
}
