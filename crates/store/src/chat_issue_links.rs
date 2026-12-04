//! Issues linked to a chat (`chat_issue_links`, migration 0045): a copy of what a chip draws, and
//! whether a turn has carried the issue to the agent yet.
//!
//! Every write publishes the chat as changed, so the apps read the links again.

use ot_api::domain::{ChatId, ChatIssueLink, IssueSummary, RepositoryId, UnixMillis};

use crate::{Store, StoreError};

struct LinkRow {
    repository_id: String,
    issue_key: String,
    display_key: String,
    title: String,
    url: String,
    tracker: String,
    linked_at: i64,
    sent_at: Option<i64>,
}

impl TryFrom<LinkRow> for ChatIssueLink {
    type Error = StoreError;

    fn try_from(row: LinkRow) -> Result<Self, StoreError> {
        Ok(Self {
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            key: row.issue_key,
            display_key: row.display_key,
            title: row.title,
            url: row.url,
            tracker: row.tracker.parse().map_err(StoreError::corrupt)?,
            linked_at: UnixMillis(row.linked_at),
            sent: row.sent_at.is_some(),
        })
    }
}

impl Store {
    /// Link `issue`, read from `repository_id`'s tracker, to a chat. Linking it again refreshes
    /// the copy (key, title, url) and keeps when it was first linked and whether it was sent.
    /// Returns the chat's links.
    pub async fn link_chat_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        issue: &IssueSummary,
    ) -> Result<Vec<ChatIssueLink>, StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        let display_key = issue.display_key();
        let tracker = issue.tracker.as_str();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO chat_issue_links
                 (chat_id, repository_id, issue_key, display_key, title, url, tracker, linked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (chat_id, repository_id, issue_key) DO UPDATE SET
                 display_key = excluded.display_key, title = excluded.title,
                 url = excluded.url, tracker = excluded.tracker",
            chat,
            repository,
            issue.key,
            display_key,
            issue.title,
            issue.url,
            tracker,
            now,
        )
        .execute(&self.pool)
        .await?;
        self.publish_chat_changed(chat_id).await;
        self.chat_issue_links(chat_id).await
    }

    /// Unlink an issue from a chat (a no-op when it is not linked). Returns the chat's links.
    pub async fn unlink_chat_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: &str,
    ) -> Result<Vec<ChatIssueLink>, StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        let removed = sqlx::query!(
            "DELETE FROM chat_issue_links
             WHERE chat_id = ?1 AND repository_id = ?2 AND issue_key = ?3",
            chat,
            repository,
            key,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if removed > 0 {
            self.publish_chat_changed(chat_id).await;
        }
        self.chat_issue_links(chat_id).await
    }

    /// A chat's linked issues, in the order they were linked.
    pub async fn chat_issue_links(
        &self,
        chat_id: ChatId,
    ) -> Result<Vec<ChatIssueLink>, StoreError> {
        let chat = chat_id.to_string();
        sqlx::query_as!(
            LinkRow,
            r#"SELECT repository_id AS "repository_id!", issue_key AS "issue_key!",
                      display_key AS "display_key!", title AS "title!", url AS "url!",
                      tracker AS "tracker!", linked_at AS "linked_at!", sent_at AS "sent_at?"
               FROM chat_issue_links WHERE chat_id = ?1
               ORDER BY linked_at, repository_id, issue_key"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(ChatIssueLink::try_from)
        .collect()
    }

    /// The links no turn has carried to the agent yet, in the order they were linked.
    pub async fn unsent_chat_issue_links(
        &self,
        chat_id: ChatId,
    ) -> Result<Vec<ChatIssueLink>, StoreError> {
        let chat = chat_id.to_string();
        sqlx::query_as!(
            LinkRow,
            r#"SELECT repository_id AS "repository_id!", issue_key AS "issue_key!",
                      display_key AS "display_key!", title AS "title!", url AS "url!",
                      tracker AS "tracker!", linked_at AS "linked_at!", sent_at AS "sent_at?"
               FROM chat_issue_links WHERE chat_id = ?1 AND sent_at IS NULL
               ORDER BY linked_at, repository_id, issue_key"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(ChatIssueLink::try_from)
        .collect()
    }

    /// Mark these links of a chat sent (a turn carried them). One already sent keeps its time.
    pub async fn mark_chat_issue_links_sent(
        &self,
        chat_id: ChatId,
        links: &[(RepositoryId, String)],
    ) -> Result<(), StoreError> {
        if links.is_empty() {
            return Ok(());
        }
        let chat = chat_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.pool.begin().await?;
        for (repository_id, key) in links {
            let repository = repository_id.to_string();
            sqlx::query!(
                "UPDATE chat_issue_links SET sent_at = COALESCE(sent_at, ?4)
                 WHERE chat_id = ?1 AND repository_id = ?2 AND issue_key = ?3",
                chat,
                repository,
                key,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.publish_chat_changed(chat_id).await;
        Ok(())
    }
}
