//! A thread's browser tabs (migration 0100, plan 01a27bad): the address, title, order and
//! selection of the pages the user opened beside a chat. Page state is never kept: the browser
//! holds that while a tab is open, and a tab opens again at its address after a restart.
//!
//! Archiving or deleting the chat removes its tabs (a trigger, so every path that does either is
//! covered), as a hard delete does.
//!
//! A tab's owner is a thread or a standalone Browser page (migration 0102): a window tab's page
//! outside any thread, whose id is minted as a thread's is. Removing the page removes its tabs.

use std::borrow::Cow;

use ot_api::BrowserTab;
use ot_api::domain::{BrowserTabId, ChatId, UnixMillis};

use crate::{Store, StoreError};

struct TabRow {
    id: String,
    chat_id: String,
    url: String,
    title: String,
    selected: i64,
}

impl TryFrom<TabRow> for BrowserTab {
    type Error = StoreError;

    fn try_from(row: TabRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            url: row.url,
            title: row.title,
            selected: row.selected != 0,
            live: None,
        })
    }
}

async fn tabs_in(
    conn: &mut sqlx::SqliteConnection,
    chat_id: &str,
) -> Result<Vec<BrowserTab>, StoreError> {
    sqlx::query_as!(
        TabRow,
        r#"SELECT id AS "id!", chat_id AS "chat_id!", url AS "url!", title AS "title!",
                  selected AS "selected!"
           FROM chat_browser_tabs WHERE chat_id = ?1 ORDER BY position, created_at, id"#,
        chat_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(BrowserTab::try_from)
    .collect()
}

async fn chat_of(conn: &mut sqlx::SqliteConnection, tab: &str) -> Result<String, StoreError> {
    sqlx::query_scalar!(
        r#"SELECT chat_id AS "chat_id!" FROM chat_browser_tabs WHERE id = ?1"#,
        tab
    )
    .fetch_optional(conn)
    .await?
    .ok_or(StoreError::NotFound("browser tab"))
}

async fn select_in(
    conn: &mut sqlx::SqliteConnection,
    chat: &str,
    tab: &str,
) -> Result<(), StoreError> {
    // Clear first: the partial unique index allows one selected tab per chat at any moment.
    sqlx::query!(
        "UPDATE chat_browser_tabs SET selected = 0 WHERE chat_id = ?1 AND selected = 1 AND id <> ?2",
        chat,
        tab,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE chat_browser_tabs SET selected = 1 WHERE id = ?1 AND chat_id = ?2",
        tab,
        chat,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

fn parse_chat(chat: &str) -> Result<ChatId, StoreError> {
    chat.parse().map_err(StoreError::corrupt)
}

impl Store {
    /// A chat's (or Browser page's) tabs, in order. `NotFound("chat")` for a chat or page that
    /// does not exist.
    pub async fn browser_tabs(&self, chat_id: ChatId) -> Result<Vec<BrowserTab>, StoreError> {
        let chat = chat_id.to_string();
        let mut conn = self.pool.acquire().await?;
        let exists = sqlx::query_scalar!(
            r#"SELECT (EXISTS (SELECT 1 FROM chats WHERE id = ?1)
                      OR EXISTS (SELECT 1 FROM browser_pages WHERE id = ?1)) AS "exists!: bool""#,
            chat
        )
        .fetch_one(&mut *conn)
        .await?;
        if !exists {
            return Err(StoreError::NotFound("chat"));
        }
        tabs_in(&mut conn, &chat).await
    }

    /// One tab. `NotFound("browser tab")` when it is not kept.
    pub async fn browser_tab(&self, id: BrowserTabId) -> Result<BrowserTab, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            TabRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", url AS "url!", title AS "title!",
                      selected AS "selected!"
               FROM chat_browser_tabs WHERE id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("browser tab"))?
        .try_into()
    }

    /// Add a tab showing `url` at the end of the chat's tabs, selected. `NotFound("chat")` for a
    /// chat that does not exist or is archived or deleted, and a Browser page that does not. `url` must be http or https (the
    /// caller checks it; the table refuses another scheme).
    pub async fn add_browser_tab(
        &self,
        chat_id: ChatId,
        url: &str,
    ) -> Result<BrowserTab, StoreError> {
        let url = crate::chats::without_secrets(&self.secrets, chat_id, url);
        let chat = chat_id.to_string();
        let id = BrowserTabId::new_v7().to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let added = sqlx::query!(
            "INSERT INTO chat_browser_tabs (id, chat_id, position, url, title, selected,
                                            created_at, updated_at)
             SELECT ?1, ?2,
                    COALESCE((SELECT MAX(position) + 1 FROM chat_browser_tabs WHERE chat_id = ?2), 0),
                    ?3, '', 0, ?4, ?4
             WHERE EXISTS (SELECT 1 FROM chats
                           WHERE id = ?2 AND archived_at IS NULL AND deleted_at IS NULL)
                OR EXISTS (SELECT 1 FROM browser_pages WHERE id = ?2)",
            id,
            chat,
            url,
            now,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if added == 0 {
            return Err(StoreError::NotFound("chat"));
        }
        select_in(&mut tx, &chat, &id).await?;
        tx.commit().await?;
        self.browser_tab(id.parse().map_err(StoreError::corrupt)?)
            .await
    }

    /// Remove a tab. When it was selected, the next tab, else the one before, becomes selected.
    /// Returns its chat. `NotFound("browser tab")` when it is not kept.
    pub async fn remove_browser_tab(&self, id: BrowserTabId) -> Result<ChatId, StoreError> {
        let tab = id.to_string();
        let mut tx = self.begin().await?;
        let chat = chat_of(&mut tx, &tab).await?;
        let before = tabs_in(&mut tx, &chat).await?;
        sqlx::query!("DELETE FROM chat_browser_tabs WHERE id = ?1", tab)
            .execute(&mut *tx)
            .await?;
        if let Some(index) = before.iter().position(|kept| kept.id == id)
            && before[index].selected
        {
            let next = before
                .get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|prev| before.get(prev)));
            if let Some(next) = next {
                select_in(&mut tx, &chat, &next.id.to_string()).await?;
            }
        }
        tx.commit().await?;
        parse_chat(&chat)
    }

    /// Make a tab its chat's selected one. Returns its chat.
    pub async fn select_browser_tab(&self, id: BrowserTabId) -> Result<ChatId, StoreError> {
        let tab = id.to_string();
        let mut tx = self.begin().await?;
        let chat = chat_of(&mut tx, &tab).await?;
        select_in(&mut tx, &chat, &tab).await?;
        tx.commit().await?;
        parse_chat(&chat)
    }

    /// Move a tab to `index` among its chat's tabs, clamped to the end. Returns its chat.
    pub async fn move_browser_tab(
        &self,
        id: BrowserTabId,
        index: usize,
    ) -> Result<ChatId, StoreError> {
        let tab = id.to_string();
        let mut tx = self.begin().await?;
        let chat = chat_of(&mut tx, &tab).await?;
        let mut order: Vec<String> = tabs_in(&mut tx, &chat)
            .await?
            .into_iter()
            .map(|kept| kept.id.to_string())
            .filter(|kept| *kept != tab)
            .collect();
        order.insert(index.min(order.len()), tab);
        for (position, kept) in order.iter().enumerate() {
            let position = i64::try_from(position).map_err(StoreError::corrupt)?;
            sqlx::query!(
                "UPDATE chat_browser_tabs SET position = ?2 WHERE id = ?1",
                kept,
                position,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        parse_chat(&chat)
    }

    /// Record the page a tab shows. A tab that is gone (closed meanwhile) is not an error.
    /// Returns whether anything changed.
    pub async fn set_browser_tab_page(
        &self,
        id: BrowserTabId,
        url: &str,
        title: &str,
    ) -> Result<bool, StoreError> {
        let tab = id.to_string();
        let now = UnixMillis::now().0;
        let (mut url, mut title) = (Cow::Borrowed(url), Cow::Borrowed(title));
        if self.secrets.any() {
            let mut conn = self.pool.acquire().await?;
            let Ok(chat) = chat_of(&mut conn, &tab).await else {
                return Ok(false);
            };
            if let Some(scrubber) = crate::chats::scrubber_of(&self.secrets, &chat) {
                url = scrubber.text(&url).into_owned().into();
                title = scrubber.text(&title).into_owned().into();
            }
        }
        let changed = sqlx::query!(
            "UPDATE chat_browser_tabs SET url = ?2, title = ?3, updated_at = ?4
             WHERE id = ?1 AND (url <> ?2 OR title <> ?3)",
            tab,
            url,
            title,
            now,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(changed > 0)
    }

    /// A new standalone Browser page, with no tabs: its id, minted as a thread's is.
    pub async fn add_browser_page(&self) -> Result<ChatId, StoreError> {
        let id = ChatId::new_v7();
        let text = id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO browser_pages (id, created_at) VALUES (?1, ?2)",
            text,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Remove a Browser page and its tabs. Returns whether it was kept.
    pub async fn remove_browser_page(&self, id: ChatId) -> Result<bool, StoreError> {
        let text = id.to_string();
        let removed = sqlx::query!("DELETE FROM browser_pages WHERE id = ?1", text)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(removed > 0)
    }
}
