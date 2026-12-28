//! A thread's device tabs (migration 0152, plan 01a2a1bd): the simulators, emulators and phones the
//! user opened beside a chat, one tab for each, with their order and selection. Nothing of the
//! device itself is kept: closing a tab never touches it.
//!
//! Archiving or deleting the chat removes its tabs (a trigger, and a cascade for a hard delete).

use ot_api::domain::{ChatId, UnixMillis};
use ot_api::{HostDeviceKind, HostDeviceTab};

use crate::{Store, StoreError};

struct TabRow {
    device_id: String,
    name: String,
    kind: String,
    selected: i64,
}

const fn kind_text(kind: HostDeviceKind) -> &'static str {
    match kind {
        HostDeviceKind::IosSimulator => "iosSimulator",
        HostDeviceKind::AndroidEmulator => "androidEmulator",
        HostDeviceKind::AndroidPhysical => "androidPhysical",
    }
}

impl TryFrom<TabRow> for HostDeviceTab {
    type Error = StoreError;

    fn try_from(row: TabRow) -> Result<Self, StoreError> {
        let kinds = [
            HostDeviceKind::IosSimulator,
            HostDeviceKind::AndroidEmulator,
            HostDeviceKind::AndroidPhysical,
        ];
        let kind = kinds
            .into_iter()
            .find(|kind| kind_text(*kind) == row.kind)
            .ok_or_else(|| StoreError::corrupt(format!("device kind {:?}", row.kind)))?;
        Ok(Self {
            device_id: row.device_id,
            name: row.name,
            kind,
            selected: row.selected != 0,
            // Only `otd` knows, in memory.
            agent: None,
        })
    }
}

async fn tabs_in(
    conn: &mut sqlx::SqliteConnection,
    chat: &str,
) -> Result<Vec<HostDeviceTab>, StoreError> {
    sqlx::query_as!(
        TabRow,
        r#"SELECT device_id AS "device_id!", name AS "name!", kind AS "kind!",
                  selected AS "selected!"
           FROM chat_device_tabs WHERE chat_id = ?1 ORDER BY position, created_at, device_id"#,
        chat,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(HostDeviceTab::try_from)
    .collect()
}

/// `NotFound("device tab")` when the chat has no tab of the device.
async fn select_in(
    conn: &mut sqlx::SqliteConnection,
    chat: &str,
    device_id: &str,
) -> Result<(), StoreError> {
    // Clear first: the partial unique index allows one selected tab per chat at any moment.
    sqlx::query!(
        "UPDATE chat_device_tabs SET selected = 0 WHERE chat_id = ?1 AND selected = 1",
        chat,
    )
    .execute(&mut *conn)
    .await?;
    let selected = sqlx::query!(
        "UPDATE chat_device_tabs SET selected = 1 WHERE chat_id = ?1 AND device_id = ?2",
        chat,
        device_id,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if selected == 0 {
        return Err(StoreError::NotFound("device tab"));
    }
    Ok(())
}

impl Store {
    /// A chat's device tabs, in order. `NotFound("chat")` for a chat that does not exist.
    pub async fn device_tabs(&self, chat_id: ChatId) -> Result<Vec<HostDeviceTab>, StoreError> {
        let chat = chat_id.to_string();
        let mut conn = self.pool.acquire().await?;
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM chats WHERE id = ?1) AS "exists!: bool""#,
            chat
        )
        .fetch_one(&mut *conn)
        .await?;
        if !exists {
            return Err(StoreError::NotFound("chat"));
        }
        tabs_in(&mut conn, &chat).await
    }

    /// Add a tab of a device at the end of the chat's tabs, or take the one it has, and select it.
    /// Without `front` it is selected only when no other tab is. Returns the chat's tabs.
    /// `NotFound("chat")` for a chat that does not exist or is archived or deleted.
    pub async fn open_device_tab(
        &self,
        chat_id: ChatId,
        device_id: &str,
        name: &str,
        kind: HostDeviceKind,
        front: bool,
    ) -> Result<Vec<HostDeviceTab>, StoreError> {
        let chat = chat_id.to_string();
        let kind = kind_text(kind);
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let opened = sqlx::query!(
            "INSERT INTO chat_device_tabs (chat_id, device_id, name, kind, position, selected,
                                           created_at)
             SELECT ?1, ?2, ?3, ?4,
                    COALESCE((SELECT MAX(position) + 1 FROM chat_device_tabs WHERE chat_id = ?1), 0),
                    0, ?5
             WHERE EXISTS (SELECT 1 FROM chats
                           WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL)
             ON CONFLICT (chat_id, device_id) DO UPDATE SET name = excluded.name",
            chat,
            device_id,
            name,
            kind,
            now,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if opened == 0 {
            return Err(StoreError::NotFound("chat"));
        }
        let mut tabs = tabs_in(&mut tx, &chat).await?;
        if front || !tabs.iter().any(|tab| tab.selected) {
            select_in(&mut tx, &chat, device_id).await?;
            tabs = tabs_in(&mut tx, &chat).await?;
        }
        tx.commit().await?;
        Ok(tabs)
    }

    /// Remove a tab. When it was selected, the next tab, else the one before, becomes selected.
    /// Returns the chat's tabs; one that is gone already is not an error.
    pub async fn close_device_tab(
        &self,
        chat_id: ChatId,
        device_id: &str,
    ) -> Result<Vec<HostDeviceTab>, StoreError> {
        let chat = chat_id.to_string();
        let mut tx = self.begin().await?;
        let before = tabs_in(&mut tx, &chat).await?;
        sqlx::query!(
            "DELETE FROM chat_device_tabs WHERE chat_id = ?1 AND device_id = ?2",
            chat,
            device_id,
        )
        .execute(&mut *tx)
        .await?;
        if let Some(index) = before.iter().position(|tab| tab.device_id == device_id)
            && before[index].selected
        {
            let next = before
                .get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|prev| before.get(prev)));
            if let Some(next) = next {
                select_in(&mut tx, &chat, &next.device_id).await?;
            }
        }
        let tabs = tabs_in(&mut tx, &chat).await?;
        tx.commit().await?;
        Ok(tabs)
    }

    /// Make a tab its chat's selected one, and return the chat's tabs. `NotFound("device tab")`
    /// when the chat has none of the device.
    pub async fn select_device_tab(
        &self,
        chat_id: ChatId,
        device_id: &str,
    ) -> Result<Vec<HostDeviceTab>, StoreError> {
        let chat = chat_id.to_string();
        let mut tx = self.begin().await?;
        select_in(&mut tx, &chat, device_id).await?;
        let tabs = tabs_in(&mut tx, &chat).await?;
        tx.commit().await?;
        Ok(tabs)
    }
}
