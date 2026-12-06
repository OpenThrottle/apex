//! "Always allow in this thread" rules (migration 0065).
//!
//! A rule belongs to one chat and is read by id and chat together, so no call reaches another
//! chat's rules. [`Store::record_permission_request`] reads the chat's rules inside its own
//! transaction and answers a matching tool prompt itself (see `chat_permissions`), so a revoke
//! commits before the next request is recorded and is seen by it. Nothing copies a rule: a fork, a
//! child and a rewind are other chats or the same one, and a chat's rules are only ever its own.

use ot_api::domain::{ChatId, ChatRule, ChatRuleId, RuleKind, RuleSpec, UnixMillis};

use crate::{Store, StoreError};

struct RuleRow {
    id: String,
    chat_id: String,
    tool: String,
    kind: String,
    value: String,
    created_at: i64,
}

impl TryFrom<RuleRow> for ChatRule {
    type Error = StoreError;

    fn try_from(row: RuleRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            spec: RuleSpec {
                tool: row.tool,
                kind: RuleKind::parse(&row.kind)
                    .ok_or_else(|| StoreError::corrupt(format!("rule kind {}", row.kind)))?,
                value: row.value,
            },
            created_at: UnixMillis(row.created_at),
        })
    }
}

/// The rules of `chat_id`, oldest first, on `conn`.
pub(crate) async fn rules_in(
    conn: &mut sqlx::SqliteConnection,
    chat_id: &str,
) -> Result<Vec<ChatRule>, StoreError> {
    sqlx::query_as!(
        RuleRow,
        r#"SELECT id AS "id!", chat_id AS "chat_id!", tool AS "tool!", kind AS "kind!",
                  value AS "value!", created_at AS "created_at!"
           FROM chat_rules WHERE chat_id = ?1 ORDER BY created_at, id"#,
        chat_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ChatRule::try_from)
    .collect()
}

impl Store {
    /// Always allow `spec` in the chat. Allowing the same thing again keeps the one rule (and
    /// returns it). `NotFound("chat")` when the chat does not exist.
    pub async fn add_chat_rule(
        &self,
        chat_id: ChatId,
        spec: &RuleSpec,
    ) -> Result<ChatRule, StoreError> {
        let chat = chat_id.to_string();
        let id = ChatRuleId::new_v7().to_string();
        let kind = spec.kind.as_str();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let added = sqlx::query!(
            "INSERT INTO chat_rules (id, chat_id, tool, kind, value, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM chats WHERE id = ?2)
             ON CONFLICT (chat_id, tool, kind, value) DO NOTHING",
            id,
            chat,
            spec.tool,
            kind,
            spec.value,
            now,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let stored = sqlx::query_as!(
            RuleRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", tool AS "tool!", kind AS "kind!",
                      value AS "value!", created_at AS "created_at!"
               FROM chat_rules
               WHERE chat_id = ?1 AND tool = ?2 AND kind = ?3 AND value = ?4"#,
            chat,
            spec.tool,
            kind,
            spec.value,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        if added > 0 {
            self.publish_chat_changed(chat_id).await;
        }
        stored.try_into()
    }

    /// The chat's rules, oldest first.
    pub async fn list_chat_rules(&self, chat_id: ChatId) -> Result<Vec<ChatRule>, StoreError> {
        let chat = chat_id.to_string();
        let mut conn = self.pool.acquire().await?;
        rules_in(&mut conn, &chat).await
    }

    /// Revoke one rule of the chat. `NotFound("rule")` when the chat has no such rule, which is
    /// also what another chat's rule id gets.
    pub async fn revoke_chat_rule(
        &self,
        chat_id: ChatId,
        rule_id: ChatRuleId,
    ) -> Result<(), StoreError> {
        let (chat, rule) = (chat_id.to_string(), rule_id.to_string());
        let removed = sqlx::query!(
            "DELETE FROM chat_rules WHERE id = ?1 AND chat_id = ?2",
            rule,
            chat,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if removed == 0 {
            return Err(StoreError::NotFound("rule"));
        }
        self.publish_chat_changed(chat_id).await;
        Ok(())
    }
}
