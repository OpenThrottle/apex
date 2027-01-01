//! A subagent an agent starts itself (OT plan 95d8cd91, P8): a read-only child thread of the chat
//! whose turn started it, marked native, with one turn of its own that holds its timeline. It has
//! no job, so nothing runs for it; the runner appends its events and settles its turn.

use ot_api::domain::{Chat, ChatId, ChatTurn, NewChat, NewChatTurn};

use crate::chats::{append_turn_in, get_chat_in, insert_chat_in, mark_app_sent_in};
use crate::{Store, StoreError};

impl Store {
    /// Create the thread of a native subagent of `parent`, titled `title`, with its running turn
    /// (`prompt`, the subagent's task). The thread has no checkout and is in no list. Refused when
    /// the parent is unknown or deleted.
    pub async fn create_native_subagent(
        &self,
        parent: ChatId,
        title: &str,
        prompt: &str,
    ) -> Result<(Chat, ChatTurn), StoreError> {
        let parent_key = parent.to_string();
        let mut tx = self.begin().await?;
        let parent_chat = get_chat_in(&mut tx, &parent_key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        if parent_chat.deleted_at.is_some() {
            return Err(StoreError::Invalid("the parent chat is deleted".to_owned()));
        }
        let new = NewChat {
            id: None,
            title: crate::chats::without_secrets(&self.secrets, parent, title).into_owned(),
            title_set_by_user: true,
            driver: parent_chat.driver.clone(),
            model: parent_chat.model.clone(),
            effort: None,
            // Read-only, so nothing here ever runs: it shows the access the subagent ran under,
            // its parent's.
            access: parent_chat.access,
            targets: Vec::new(),
        };
        let chat = insert_chat_in(&mut tx, &new, None, Some(&parent_key), None).await?;
        // It sees what its parent's agent does.
        self.secrets.inherit(chat.id, parent);
        let key = chat.id.to_string();
        sqlx::query!("UPDATE chats SET native_subagent = 1 WHERE id = ?1", key)
            .execute(&mut *tx)
            .await?;
        // A thread archived or deleted with its parent starts that way.
        sqlx::query!(
            "UPDATE chats SET archived_at = (SELECT archived_at FROM chats WHERE id = ?2)
             WHERE id = ?1",
            key,
            parent_key,
        )
        .execute(&mut *tx)
        .await?;
        let mut turn = append_turn_in(
            &self.secrets,
            &mut tx,
            &NewChatTurn {
                chat_id: chat.id,
                prompt: prompt.to_owned(),
                model: chat.model.clone(),
                effort: None,
                access: parent_chat.access,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            },
            false,
            None,
        )
        .await?;
        mark_app_sent_in(&mut tx, &mut turn).await?;
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        let turn = self.start_chat_turn(turn.id).await?;
        Ok((chat, turn))
    }

    /// The turns still open in the native subagent threads below `parent`, nested ones first: what
    /// ends with the parent's turn.
    pub async fn open_native_subagent_turns(
        &self,
        parent: ChatId,
    ) -> Result<Vec<ChatTurn>, StoreError> {
        let key = parent.to_string();
        let ids = sqlx::query_scalar!(
            r#"WITH RECURSIVE below (id, depth) AS (
                   SELECT id, 1 FROM chats WHERE parent_chat_id = ?1 AND native_subagent = 1
                   UNION
                   SELECT c.id, below.depth + 1 FROM chats c JOIN below ON c.parent_chat_id = below.id
                   WHERE below.depth < 32 AND c.native_subagent = 1
               )
               SELECT t.id AS "id!: String" FROM below
               JOIN chats c ON c.id = below.id
               JOIN chat_turns t ON t.chat_id = below.id AND t.status IN ('RUNNING', 'QUEUED')
               ORDER BY below.depth DESC, c.created_at, c.id"#,
            key,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut turns = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(turn) = self
                .get_chat_turn(id.parse().map_err(StoreError::corrupt)?)
                .await?
            {
                turns.push(turn);
            }
        }
        Ok(turns)
    }
}
