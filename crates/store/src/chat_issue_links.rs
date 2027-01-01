//! Issues linked to a chat (`chat_issue_links`, migration 0045): a copy of what a chip draws, and
//! whether a turn has carried the issue to the agent yet.
//!
//! Every write publishes the chat as changed, so the apps read the links again.

use ot_api::domain::{
    ChatId, ChatIssueLink, ChatState, IssueSummary, LinkedThreadPullRequest,
    LinkedThreadPullRequestState, LinkedWork, LinkedWorkEntry, RepositoryId, RunSubject,
    UnixMillis, WorkStatus,
};

use sqlx::SqliteConnection;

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

/// Link a triggered run's thread to the issue the run is about, if it is about one. It counts as
/// sent: the run's own prompt carries the issue, marked as outside text, and the runner would put it
/// before the prompt unmarked.
pub(crate) async fn link_run_issue_in(
    conn: &mut SqliteConnection,
    chat_id: ChatId,
    subject: Option<&RunSubject>,
    now: UnixMillis,
) -> Result<(), StoreError> {
    let Some(RunSubject::Issue {
        repository_id,
        tracker,
        key,
        title,
        url,
    }) = subject
    else {
        return Ok(());
    };
    let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
    let display_key = tracker.display_key(key);
    let tracker = tracker.as_str();
    sqlx::query!(
        "INSERT INTO chat_issue_links
             (chat_id, repository_id, issue_key, display_key, title, url, tracker, linked_at, sent_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
         ON CONFLICT (chat_id, repository_id, issue_key) DO UPDATE SET
             display_key = excluded.display_key, title = excluded.title, url = excluded.url,
             tracker = excluded.tracker, sent_at = COALESCE(sent_at, excluded.sent_at)",
        chat,
        repository,
        key,
        display_key,
        title,
        url,
        tracker,
        now.0,
    )
    .execute(conn)
    .await?;
    Ok(())
}

impl Store {
    /// Remember that `chat_id`'s agent filed issue `key` in `repository_id`'s tracker.
    pub async fn record_created_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: &str,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        sqlx::query!(
            "INSERT INTO chat_created_issues (chat_id, repository_id, issue_key, created_at)
             SELECT id, ?2, ?3, ?4 FROM chats WHERE id = ?1
             ON CONFLICT DO NOTHING",
            chat,
            repository,
            key,
            now.0,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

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

    /// The work linked to each of `keys` in `repository_id`, one entry per key in the order given
    /// (a key nothing is linked to has no entries). Plans come first, then threads; within each,
    /// the oldest link first. A plan shows its status and how many of its tasks are resolved
    /// (`WorkStatus::is_resolved`); a thread shows its derived run state and its first pull
    /// request, and a deleted chat is not listed.
    pub async fn linked_work(
        &self,
        repository_id: RepositoryId,
        keys: &[String],
    ) -> Result<Vec<LinkedWork>, StoreError> {
        let mut found: Vec<LinkedWork> = Vec::new();
        for key in keys {
            if !found.iter().any(|work| &work.key == key) {
                found.push(LinkedWork {
                    key: key.clone(),
                    entries: Vec::new(),
                });
            }
        }
        if found.is_empty() {
            return Ok(found);
        }
        let repository = repository_id.to_string();
        let keys_json = serde_json::to_string(keys).map_err(StoreError::corrupt)?;
        let plans = sqlx::query!(
            r#"SELECT l.issue_key AS "issue_key!", p.id AS "plan_id!", p.title AS "title!",
                      p.status AS "status!", l.linked_at AS "linked_at!",
                      (SELECT COUNT(*) FROM tasks t WHERE t.plan_id = p.id) AS "total!: i64",
                      (SELECT COUNT(*) FROM tasks t WHERE t.plan_id = p.id
                         AND t.status IN ('COMPLETED', 'SKIPPED', 'PROMOTED', 'CANCELED'))
                          AS "completed!: i64"
               FROM plan_issue_links l
               JOIN plans p ON p.id = l.plan_id
               WHERE l.repository_id = ?1
                 AND l.issue_key IN (SELECT value FROM json_each(?2))
               ORDER BY l.linked_at, p.id"#,
            repository,
            keys_json,
        )
        .fetch_all(&self.pool)
        .await?;
        for row in plans {
            let entry = LinkedWorkEntry::Plan {
                plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
                title: row.title,
                status: row
                    .status
                    .parse::<WorkStatus>()
                    .map_err(StoreError::corrupt)?,
                completed_tasks: u32::try_from(row.completed).map_err(StoreError::corrupt)?,
                total_tasks: u32::try_from(row.total).map_err(StoreError::corrupt)?,
                linked_at: Some(UnixMillis(row.linked_at)),
            };
            if let Some(work) = found.iter_mut().find(|work| work.key == row.issue_key) {
                work.entries.push(entry);
            }
        }
        let rows = sqlx::query!(
            r#"SELECT l.issue_key AS "issue_key!", c.id AS "chat_id!", c.title AS "title!",
                      s.state AS "state!", p.url AS "pr_url?", p.merged_at AS "pr_merged_at?",
                      p.created_at AS "pr_created_at?", l.linked_at AS "linked_at!"
               FROM chat_issue_links l
               JOIN chats c ON c.id = l.chat_id AND c.deleted_at IS NULL
               JOIN chat_states s ON s.chat_id = c.id
               LEFT JOIN chat_pull_requests p ON p.chat_id = c.id AND p.rowid = (
                   SELECT p2.rowid FROM chat_pull_requests p2 WHERE p2.chat_id = c.id
                   ORDER BY p2.created_at, p2.repository_id LIMIT 1)
               WHERE l.repository_id = ?1
                 AND l.issue_key IN (SELECT value FROM json_each(?2))
               ORDER BY l.linked_at, c.id"#,
            repository,
            keys_json,
        )
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            // The view's names are `ChatState::as_str`'s; an unknown one reads as idle.
            let state = [
                ChatState::NeedsYou,
                ChatState::Working,
                ChatState::ToReview,
                ChatState::Idle,
            ]
            .into_iter()
            .find(|state| state.as_str() == row.state)
            .unwrap_or(ChatState::Idle);
            let pull_request = row.pr_url.map(|url| LinkedThreadPullRequest {
                url,
                state: if row.pr_merged_at.is_some() {
                    LinkedThreadPullRequestState::Merged
                } else {
                    LinkedThreadPullRequestState::Open
                },
                opened_at: row.pr_created_at.map(UnixMillis),
            });
            let entry = LinkedWorkEntry::Thread {
                chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
                title: row.title,
                state,
                pull_request,
                linked_at: Some(UnixMillis(row.linked_at)),
            };
            if let Some(work) = found.iter_mut().find(|work| work.key == row.issue_key) {
                work.entries.push(entry);
            }
        }
        Ok(found)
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
