//! Edit from here (plan 01a29437): the turns from one message on are marked with the edit that hid
//! them, and the chat starts a new agent session, which is handed the turns still shown. One edit
//! per chat can be undone, until the next send or the next new session.

use ot_api::ComposerStashContent;
use ot_api::domain::{
    AgentSessionEnd, ChatId, ChatTurn, ChatTurnId, ChatTurnKind, ComposerStashId, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::agent_sessions::next_agent_session_in;
use crate::chat_hub::KIND_HISTORY_CHANGED;
use crate::chats::{chat_running_in, get_chat_in, get_turn_in, insert_chat_event_in};
use crate::composer_drafts::insert_stash;
use crate::{Store, StoreError};

/// Forget a chat's undoable edit: its hidden turns stay hidden for good.
pub(crate) async fn end_edit_undo_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<(), StoreError> {
    sqlx::query!("DELETE FROM chat_edits WHERE chat_id = ?1", chat_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// The turn an edit goes back to before, refused when the chat cannot be edited from it.
async fn editable_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
    turn_id: &str,
) -> Result<ChatTurn, StoreError> {
    let chat = get_chat_in(conn, chat_id)
        .await?
        .ok_or(StoreError::NotFound("chat"))?;
    if chat.archived_at.is_some() {
        return Err(crate::error::Refusal::ChatArchived { chat_id: chat.id }.into());
    }
    let turn = get_turn_in(conn, turn_id)
        .await?
        .filter(|turn| turn.chat_id == chat.id)
        .ok_or(StoreError::NotFound("turn"))?;
    let hidden = sqlx::query_scalar!(
        r#"SELECT (rewound_by IS NOT NULL) AS "hidden!: bool" FROM chat_turns WHERE id = ?1"#,
        turn_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    if hidden {
        return Err(StoreError::NotFound("turn"));
    }
    if turn.kind != ChatTurnKind::Prompt || turn.app_sent {
        return Err(StoreError::Invalid(
            "only a message you wrote can be edited".to_owned(),
        ));
    }
    let open = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                          WHERE chat_id = ?1 AND status IN ('QUEUED', 'RUNNING'))
               AS "open!: bool""#,
        chat_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    if open || chat_running_in(conn, chat_id).await? {
        return Err(StoreError::Invalid(
            "a turn is queued or running: wait for it or cancel it first".to_owned(),
        ));
    }
    Ok(turn)
}

/// What [`Store::edit_from_turn`] did.
#[derive(Debug)]
pub struct EditedFrom {
    pub turn: ChatTurn,
    /// The stash made of the draft that was in the composer.
    pub stash_id: Option<ComposerStashId>,
}

impl Store {
    /// The turn an edit would go back to before, refused as [`Store::edit_from_turn`] refuses.
    pub async fn editable_turn(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> Result<ChatTurn, StoreError> {
        let mut conn = self.pool.acquire().await?;
        editable_in(&mut conn, &chat_id.to_string(), &turn_id.to_string()).await
    }

    /// Hide `turn_id` and every turn after it but `keep` (a rewind's marker, made in the same
    /// step), end the agent session as `rewound` and begin one that resumes nothing, and put
    /// `stash` away. All or nothing. A second edit before the next send joins the first, so one
    /// undo brings both back.
    pub async fn edit_from_turn(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        keep: Option<ChatTurnId>,
        stash: Option<&ComposerStashContent>,
    ) -> Result<EditedFrom, StoreError> {
        let chat = chat_id.to_string();
        let keep = keep.map(|id| id.to_string()).unwrap_or_default();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let turn = editable_in(&mut tx, &chat, &turn_id.to_string()).await?;
        let stash_id = match stash {
            Some(content) => Some(insert_stash(&mut tx, content, now).await?),
            None => None,
        };
        let pending = sqlx::query!(
            "SELECT edit_id, session_seq, fork_session_id FROM chat_edits WHERE chat_id = ?1",
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let edit_id = pending
            .as_ref()
            .map_or_else(|| ChatTurnId::new_v7().to_string(), |e| e.edit_id.clone());
        sqlx::query!(
            "UPDATE chat_turns SET rewound_by = ?3
             WHERE chat_id = ?1 AND seq >= ?2 AND rewound_by IS NULL AND id != ?4",
            chat,
            turn.seq,
            edit_id,
            keep,
        )
        .execute(&mut *tx)
        .await?;
        if pending.is_none() {
            let fork = sqlx::query_scalar!("SELECT fork_session_id FROM chats WHERE id = ?1", chat)
                .fetch_one(&mut *tx)
                .await?;
            let (ended, _, _) = next_agent_session_in(
                &self.secrets,
                &mut tx,
                &chat,
                AgentSessionEnd::Rewound,
                false,
                None,
                None,
                None,
            )
            .await?;
            sqlx::query!(
                "INSERT INTO chat_edits (chat_id, edit_id, session_seq, fork_session_id)
                 VALUES (?1, ?2, ?3, ?4)",
                chat,
                edit_id,
                ended.seq,
                fork,
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query!(
            "UPDATE chats SET unread = 0, updated_at = ?2 WHERE id = ?1",
            chat,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let payload = serde_json::json!({});
        let event = insert_chat_event_in(
            &self.secrets,
            &mut tx,
            &chat,
            None,
            KIND_HISTORY_CHANGED,
            &payload,
        )
        .await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        self.publish_chat_changed(chat_id).await;
        Ok(EditedFrom { turn, stash_id })
    }

    /// Bring back the turns the chat's last edit hid, with the agent session it ended.
    pub async fn undo_edit(&self, chat_id: ChatId) -> Result<(), StoreError> {
        let chat = chat_id.to_string();
        let mut tx = self.begin().await?;
        let edit = sqlx::query!(
            "SELECT edit_id, session_seq, fork_session_id FROM chat_edits WHERE chat_id = ?1",
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::Invalid("there is no edit to undo".to_owned()))?;
        if chat_running_in(&mut tx, &chat).await? {
            return Err(StoreError::Invalid(
                "a turn is in flight; wait for it or cancel it first".to_owned(),
            ));
        }
        sqlx::query!(
            "UPDATE chat_turns SET rewound_by = NULL WHERE chat_id = ?1 AND rewound_by = ?2",
            chat,
            edit.edit_id,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM chat_sessions WHERE chat_id = ?1 AND seq > ?2",
            chat,
            edit.session_seq,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE chat_sessions SET ended_at = NULL, end_reason = NULL
             WHERE chat_id = ?1 AND seq = ?2",
            chat,
            edit.session_seq,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE chats SET fork_session_id = ?2 WHERE id = ?1",
            chat,
            edit.fork_session_id,
        )
        .execute(&mut *tx)
        .await?;
        end_edit_undo_in(&mut tx, &chat).await?;
        let payload = serde_json::json!({});
        let event = insert_chat_event_in(
            &self.secrets,
            &mut tx,
            &chat,
            None,
            KIND_HISTORY_CHANGED,
            &payload,
        )
        .await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        self.publish_chat_changed(chat_id).await;
        Ok(())
    }

    /// How many turns the chat's undoable edit hid; `None` when there is none to undo.
    pub async fn undoable_edit(&self, chat_id: ChatId) -> Result<Option<u32>, StoreError> {
        let chat = chat_id.to_string();
        let count = sqlx::query_scalar!(
            r#"SELECT (SELECT COUNT(*) FROM chat_turns t
                       WHERE t.chat_id = e.chat_id AND t.rewound_by = e.edit_id) AS "count!: i64"
               FROM chat_edits e WHERE e.chat_id = ?1"#,
            chat,
        )
        .fetch_optional(&self.pool)
        .await?;
        count
            .map(|count| u32::try_from(count).map_err(StoreError::corrupt))
            .transpose()
    }

    /// The `seq` of every turn of the chat that an edit hid, ascending.
    pub async fn rewound_turn_seqs(&self, chat_id: ChatId) -> Result<Vec<i64>, StoreError> {
        let chat = chat_id.to_string();
        Ok(sqlx::query_scalar!(
            "SELECT seq FROM chat_turns WHERE chat_id = ?1 AND rewound_by IS NOT NULL ORDER BY seq",
            chat,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Keep what the composer held when `turn_id` was sent, for an edit to put back.
    pub async fn set_turn_composed(
        &self,
        turn_id: ChatTurnId,
        content: &ComposerStashContent,
    ) -> Result<(), StoreError> {
        let id = turn_id.to_string();
        let mut json = serde_json::to_value(content).map_err(StoreError::corrupt)?;
        if self.secrets.any()
            && let Some(turn) = self.get_chat_turn(turn_id).await?
            && let Some(scrubber) = self.secrets.scrubber(turn.chat_id)
        {
            scrubber.payload(&mut json);
        }
        let json = json.to_string();
        let done = sqlx::query!(
            "UPDATE chat_turns SET composed = ?2 WHERE id = ?1",
            id,
            json,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("turn"));
        }
        Ok(())
    }

    /// What [`Store::set_turn_composed`] kept.
    pub async fn turn_composed(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<ComposerStashContent>, StoreError> {
        let id = turn_id.to_string();
        sqlx::query_scalar!("SELECT composed FROM chat_turns WHERE id = ?1", id)
            .fetch_optional(&self.pool)
            .await?
            .flatten()
            .map(|json| serde_json::from_str(&json).map_err(StoreError::corrupt))
            .transpose()
    }
}
