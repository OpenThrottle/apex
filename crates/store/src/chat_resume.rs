//! A thread's resume after a usage limit (plan 01a29ab9, decision 7): `chats.resume_at`, when the
//! daemon sends [`ot_api::domain::RESUME_PROMPT`] as a new turn of it.
//!
//! The time is stored, so it survives a restart. The service's resume loop takes each due chat
//! with [`Store::take_due_resumes`], one UPDATE that clears the time as it returns the chat, so a
//! resume fires at most once. Any send (`send_turn`), an archive and a delete clear it first. With
//! `chat.autoResume` on, a turn that ends on a limit sets it in the transaction that settles the
//! turn ([`auto_resume_in`]).

use ot_api::domain::{Chat, ChatId, ChatTurn, SettingKey, TurnStatus, UnixMillis, resume_at_reset};
use sqlx::SqliteConnection;

use crate::chats::finish_chat_update;
use crate::{Store, StoreError};

/// The usage limit the chat's latest turn ended on: its window and reset (Unix seconds), each
/// unknown when the agent did not say. `None` when that turn is not a failed, limited one.
pub(crate) async fn latest_limit_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<Option<(Option<String>, Option<i64>)>, StoreError> {
    let latest = sqlx::query!(
        r#"SELECT id AS "id!", status AS "status!" FROM chat_turns
           WHERE chat_id = ?1 AND rewound_by IS NULL ORDER BY seq DESC LIMIT 1"#,
        chat_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(latest) = latest else {
        return Ok(None);
    };
    if latest.status != TurnStatus::Failed.as_str() {
        return Ok(None);
    }
    crate::schedule_runs::usage_limit_in(conn, &latest.id).await
}

/// With `chat.autoResume` on, a turn of an interactive thread (not a scheduled run's, which has
/// its own policy, nor a native subagent's) that just failed on a usage limit gets a resume a
/// minute after the reset, when the reset is known and within a day. In the settling transaction.
pub(crate) async fn auto_resume_in(
    conn: &mut SqliteConnection,
    turn: &ChatTurn,
    now: UnixMillis,
) -> Result<(), StoreError> {
    let on = crate::settings::value_in(conn, crate::settings::GLOBAL, SettingKey::ChatAutoResume)
        .await?
        .unwrap_or_else(|| SettingKey::ChatAutoResume.default_value())
        .as_bool()
        .unwrap_or(false);
    if !on {
        return Ok(());
    }
    let Some((_, resets_at)) =
        crate::schedule_runs::usage_limit_in(conn, &turn.id.to_string()).await?
    else {
        return Ok(());
    };
    let Some(at) = resume_at_reset(resets_at, now) else {
        return Ok(());
    };
    let chat_id = turn.chat_id.to_string();
    sqlx::query!(
        "UPDATE chats SET resume_at = ?2
         WHERE id = ?1 AND deleted_at IS NULL AND archived_at IS NULL AND native_subagent = 0",
        chat_id,
        at.0,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

impl Store {
    /// Resume the chat a minute after the reset of the usage limit its latest turn ended on.
    /// `INVALID` when that turn did not end on a limit, when the reset is unknown, past or more
    /// than a day away, or when the chat is archived or deleted. Setting it again keeps one time.
    pub async fn resume_chat_at_reset(&self, id: ChatId) -> Result<Chat, StoreError> {
        let key = id.to_string();
        let mut tx = self.begin().await?;
        let chat = crate::chats::get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        if chat.deleted_at.is_some() || chat.archived_at.is_some() {
            return Err(StoreError::Invalid(
                "an archived or deleted thread cannot resume".to_owned(),
            ));
        }
        let Some((_, resets_at)) = latest_limit_in(&mut tx, &key).await? else {
            return Err(StoreError::Invalid(
                "the thread's latest turn did not stop on a usage limit".to_owned(),
            ));
        };
        let Some(at) = resume_at_reset(resets_at, UnixMillis::now()) else {
            return Err(StoreError::Invalid(
                "the limit's reset is unknown, past or more than 24 hours away; resume now instead"
                    .to_owned(),
            ));
        };
        let changed = sqlx::query!("UPDATE chats SET resume_at = ?2 WHERE id = ?1", key, at.0)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let chat = finish_chat_update(&mut tx, &key, changed).await?;
        tx.commit().await?;
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// The usage limit the chat's latest turn stopped on, as [`latest_limit_in`] reads it.
    pub async fn latest_usage_limit(
        &self,
        id: ChatId,
    ) -> Result<Option<(Option<String>, Option<i64>)>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        latest_limit_in(&mut conn, &id.to_string()).await
    }

    /// Drop the chat's pending resume; nothing happens when it has none.
    pub async fn cancel_chat_resume(&self, id: ChatId) -> Result<Chat, StoreError> {
        let key = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!("UPDATE chats SET resume_at = NULL WHERE id = ?1", key)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let chat = finish_chat_update(&mut conn, &key, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Take every chat whose resume is due at `now`: one UPDATE clears each time as it returns the
    /// chat, so a resume is handed out once, even to two passes at the same moment. An archived or
    /// deleted chat is cleared and left out.
    pub async fn take_due_resumes(&self, now: UnixMillis) -> Result<Vec<ChatId>, StoreError> {
        let now = now.0;
        let mut tx = self.begin().await?;
        let rows = sqlx::query!(
            r#"UPDATE chats SET resume_at = NULL
               WHERE resume_at IS NOT NULL AND resume_at <= ?1
               RETURNING id AS "id!", deleted_at, archived_at"#,
            now,
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut due = Vec::with_capacity(rows.len());
        for row in rows {
            let id: ChatId = row.id.parse().map_err(StoreError::corrupt)?;
            self.publish_chat_changed(id).await;
            if row.deleted_at.is_none() && row.archived_at.is_none() {
                due.push(id);
            }
        }
        Ok(due)
    }

    /// The earliest pending resume, which may have passed; `None` when no chat has one.
    pub async fn next_resume(&self) -> Result<Option<UnixMillis>, StoreError> {
        let next = sqlx::query_scalar!(
            r#"SELECT MIN(resume_at) AS "next?: i64" FROM chats
               WHERE resume_at IS NOT NULL AND deleted_at IS NULL AND archived_at IS NULL"#
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(next.map(UnixMillis))
    }
}
