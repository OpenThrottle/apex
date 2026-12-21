//! Chat sidebar groups (`chat_groups`, `chats.group_id`).
//!
//! A chat is pinned or in one group, never both. Grouping, like pinning, is not activity: nothing
//! here touches `chats.updated_at`, which drives the sidebar's order and date buckets. Deleting a
//! group leaves its chats ungrouped (`ON DELETE SET NULL`).

use ot_api::domain::{CHAT_GROUP_NAME_MAX, Chat, ChatGroup, ChatGroupId, ChatId, UnixMillis};

use crate::chats::finish_chat_update;
use crate::{Store, StoreError};

/// The gap new groups leave after the last one, so a later reorder has room to breathe.
const SORT_STEP: i64 = 1000;

struct GroupRow {
    id: String,
    name: String,
    sort_order: i64,
    pinned: bool,
    thread_count: i64,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<GroupRow> for ChatGroup {
    type Error = StoreError;

    fn try_from(row: GroupRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            sort_order: row.sort_order,
            pinned: row.pinned,
            thread_count: u32::try_from(row.thread_count).unwrap_or(u32::MAX),
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// A group name, trimmed: 1 to [`CHAT_GROUP_NAME_MAX`] characters.
fn clean_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > CHAT_GROUP_NAME_MAX {
        return Err(StoreError::Invalid(format!(
            "a chat group name is 1 to {CHAT_GROUP_NAME_MAX} characters"
        )));
    }
    Ok(name)
}

async fn list_groups_in(conn: &mut sqlx::SqliteConnection) -> Result<Vec<ChatGroup>, StoreError> {
    sqlx::query_as!(
        GroupRow,
        r#"SELECT id AS "id!", name AS "name!", sort_order AS "sort_order!", pinned AS "pinned!: bool",
                  (SELECT COUNT(*) FROM chats c WHERE c.group_id = chat_groups.id AND c.deleted_at IS NULL
                     AND c.archived_at IS NULL AND c.settled_at IS NULL) AS "thread_count!: i64",
                  created_at AS "created_at!", updated_at AS "updated_at!"
           FROM chat_groups ORDER BY pinned DESC, sort_order, id"#,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ChatGroup::try_from)
    .collect()
}

impl Store {
    /// Every group, in sidebar order (`sort_order`, then id).
    pub async fn list_chat_groups(&self) -> Result<Vec<ChatGroup>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        list_groups_in(&mut conn).await
    }

    /// Create a group after the last one (`max(sort_order) + 1000`). The name is trimmed;
    /// `Invalid` when it is empty or over 80 characters.
    pub async fn create_chat_group(&self, name: &str) -> Result<ChatGroup, StoreError> {
        let name = clean_name(name)?;
        let id = ChatGroupId::new_v7().to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let row = sqlx::query_as!(
            GroupRow,
            r#"INSERT INTO chat_groups (id, name, sort_order, created_at, updated_at)
               VALUES (?1, ?2, (SELECT COALESCE(MAX(sort_order), 0) + ?4 FROM chat_groups), ?3, ?3)
               RETURNING id AS "id!", name AS "name!", sort_order AS "sort_order!", pinned AS "pinned!: bool",
                         0 AS "thread_count!: i64",
                         created_at AS "created_at!", updated_at AS "updated_at!""#,
            id,
            name,
            now,
            SORT_STEP,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        ChatGroup::try_from(row)
    }

    /// Rename a group. The name is trimmed; `Invalid` when it is empty or over 80 characters.
    pub async fn rename_chat_group(
        &self,
        id: ChatGroupId,
        name: &str,
    ) -> Result<ChatGroup, StoreError> {
        let name = clean_name(name)?;
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let row = sqlx::query_as!(
            GroupRow,
            r#"UPDATE chat_groups SET name = ?2, updated_at = ?3 WHERE id = ?1
               RETURNING id AS "id!", name AS "name!", sort_order AS "sort_order!", pinned AS "pinned!: bool",
                         0 AS "thread_count!: i64",
                         created_at AS "created_at!", updated_at AS "updated_at!""#,
            id,
            name,
            now,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("chat group"))?;
        ChatGroup::try_from(row)
    }

    /// Delete a group. Its chats stay where they are, ungrouped, and keep their `updated_at`; each
    /// reaches `chat.subscribeList` subscribers again with `groupId` cleared.
    pub async fn delete_chat_group(&self, id: ChatGroupId) -> Result<(), StoreError> {
        let key = id.to_string();
        let mut tx = self.begin().await?;
        let members =
            sqlx::query_scalar!(r#"SELECT id AS "id!" FROM chats WHERE group_id = ?1"#, key)
                .fetch_all(&mut *tx)
                .await?;
        let deleted = sqlx::query!("DELETE FROM chat_groups WHERE id = ?1", key)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if deleted == 0 {
            return Err(StoreError::NotFound("chat group"));
        }
        tx.commit().await?;
        for member in members {
            if let Ok(member) = member.parse::<ChatId>() {
                self.publish_chat_changed(member).await;
            }
        }
        Ok(())
    }

    /// Put the groups in the order of `ids`: `sort_order` becomes 1000, 2000, … in that order.
    /// Unknown and repeated ids are skipped, and groups left out follow in their existing order,
    /// so a client with a stale list cannot lose or scramble a group it has not seen. Returns the
    /// groups in their new order.
    pub async fn reorder_chat_groups(
        &self,
        ids: &[ChatGroupId],
    ) -> Result<Vec<ChatGroup>, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let mut groups = list_groups_in(&mut tx).await?;
        let mut ordered = Vec::with_capacity(groups.len());
        for id in ids {
            if let Some(at) = groups.iter().position(|group| group.id == *id) {
                ordered.push(groups.remove(at));
            }
        }
        ordered.append(&mut groups);
        // A drag never pins or unpins: pinned groups stay first, each part in the order asked for.
        ordered.sort_by_key(|group| !group.pinned);
        let mut step = 0;
        for group in &mut ordered {
            step += SORT_STEP;
            if group.sort_order != step {
                let key = group.id.to_string();
                sqlx::query!(
                    "UPDATE chat_groups SET sort_order = ?2, updated_at = ?3 WHERE id = ?1",
                    key,
                    step,
                    now,
                )
                .execute(&mut *tx)
                .await?;
                group.sort_order = step;
                group.updated_at = UnixMillis(now);
            }
        }
        tx.commit().await?;
        Ok(ordered)
    }

    /// Pin or unpin a group. Pinned groups sort before the others; `sort_order` is kept, so an
    /// unpinned group goes back among the others by it. `NotFound` for an unknown group.
    pub async fn pin_chat_group(
        &self,
        id: ChatGroupId,
        pinned: bool,
    ) -> Result<ChatGroup, StoreError> {
        let key = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE chat_groups SET pinned = ?2, updated_at = ?3 WHERE id = ?1",
            key,
            pinned,
            now,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("chat group"));
        }
        let group = list_groups_in(&mut tx)
            .await?
            .into_iter()
            .find(|group| group.id == id)
            .ok_or(StoreError::NotFound("chat group"))?;
        tx.commit().await?;
        Ok(group)
    }

    /// The chats showing in a group: not settled, snoozed, archived or deleted, in no particular order.
    /// Settling and snoozing keep `group_id`, so such a thread still belongs to the group but does not show.
    pub async fn chat_group_member_ids(&self, id: ChatGroupId) -> Result<Vec<ChatId>, StoreError> {
        let key = id.to_string();
        sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chats
               WHERE group_id = ?1 AND deleted_at IS NULL AND archived_at IS NULL
                 AND settled_at IS NULL AND snoozed_at IS NULL
               ORDER BY updated_at DESC, id"#,
            key
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|id| id.parse().map_err(StoreError::corrupt))
        .collect()
    }

    /// Move a chat into a group, or out of any with `None`. Moving in clears `pinned` (a chat is
    /// pinned or grouped, never both) and reactivates a settled chat; a snoozed one stays
    /// snoozed. `NotFound` for an unknown chat or group. Leaves
    /// `updated_at` alone.
    pub async fn set_chat_group(
        &self,
        id: ChatId,
        group: Option<ChatGroupId>,
    ) -> Result<Chat, StoreError> {
        let key = id.to_string();
        let group = group.map(|group| group.to_string());
        let now = UnixMillis::now().0;
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            "UPDATE chats SET group_id = ?2, pinned = CASE WHEN ?2 IS NULL THEN pinned ELSE 0 END,
                              pin_order = CASE WHEN ?2 IS NULL THEN pin_order ELSE NULL END,
                              unsettled_at = CASE WHEN ?2 IS NOT NULL AND settled_at IS NOT NULL
                                                  THEN ?3 ELSE unsettled_at END,
                              settled_at = CASE WHEN ?2 IS NULL THEN settled_at ELSE NULL END,
                              settled_by = CASE WHEN ?2 IS NULL THEN settled_by ELSE NULL END
             WHERE id = ?1",
            key,
            group,
            now,
        )
        .execute(&mut *conn)
        .await
        .map_err(|err| StoreError::or_missing(err, "chat group"))?
        .rows_affected();
        let chat = finish_chat_update(&mut conn, &key, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }
}
