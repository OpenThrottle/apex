//! The built-in `ot-mcp` toolsets a chat's turns get (`chat_mcp_toolsets`, migration 0110; plan
//! 01a28f12). A chat with no parent (a thread, an automation run's chat) gets every set. A delegated
//! chat gets the core tools only, plus what `delegate_chat` / `delegate_task` gave it, which is
//! stored here and never exceeds what its parent had.

use ot_api::domain::{Chat, ChatId, McpToolsets};

use crate::{Store, StoreError};

impl Store {
    /// Record the toolsets delegated chat `chat` was given, replacing any.
    pub async fn set_chat_mcp_toolsets(
        &self,
        chat: ChatId,
        toolsets: McpToolsets,
    ) -> Result<(), StoreError> {
        let chat = chat.to_string();
        let toolsets = toolsets.to_string();
        sqlx::query!(
            "INSERT INTO chat_mcp_toolsets (chat_id, toolsets) VALUES (?1, ?2)
             ON CONFLICT (chat_id) DO UPDATE SET toolsets = excluded.toolsets",
            chat,
            toolsets,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "chat"))?;
        Ok(())
    }

    /// The toolsets `chat`'s turns get: every set for a chat with no parent, else what it was
    /// given ([`Self::set_chat_mcp_toolsets`]), the core only when nothing was.
    pub async fn chat_mcp_toolsets(&self, chat: &Chat) -> Result<McpToolsets, StoreError> {
        if chat.parent_chat_id.is_none() {
            return Ok(McpToolsets::all());
        }
        let id = chat.id.to_string();
        let stored = sqlx::query_scalar!(
            "SELECT toolsets FROM chat_mcp_toolsets WHERE chat_id = ?1",
            id
        )
        .fetch_optional(&self.pool)
        .await?;
        match stored {
            Some(text) => text.parse().map_err(StoreError::corrupt),
            None => Ok(McpToolsets::none()),
        }
    }
}
