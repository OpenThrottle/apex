//! A chat's pull requests (`chat_pull_requests`, migration 0049): at most one per repository
//! (OT plan a2a61f62, decision 12).
//!
//! Two writers: the changes view opens one per repository through
//! [`Store::upsert_chat_pull_request`], and a turn whose agent opened one leaves it through
//! [`Store::set_chat_pr_url`], which finds the repository from the URL. Every change publishes the
//! chat as changed and, when the address is new, records a `prOpened` feed event.

use ot_api::FeedItem;
use ot_api::domain::{Chat, ChatId, ChatPullRequest, RepositoryId, UnixMillis};
use sqlx::SqliteConnection;

use crate::chats::get_chat_in;
use crate::{Store, StoreError};

struct PullRequestRow {
    repository_id: String,
    url: String,
    number: Option<i64>,
    merged_at: Option<i64>,
}

impl TryFrom<PullRequestRow> for ChatPullRequest {
    type Error = StoreError;

    fn try_from(row: PullRequestRow) -> Result<Self, StoreError> {
        Ok(Self {
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            url: row.url,
            number: row.number,
            merged_at: row.merged_at.map(UnixMillis),
        })
    }
}

/// A chat's pull requests, oldest first.
pub(crate) async fn pull_requests_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<Vec<ChatPullRequest>, StoreError> {
    sqlx::query_as!(
        PullRequestRow,
        r#"SELECT repository_id AS "repository_id!", url AS "url!", number, merged_at
           FROM chat_pull_requests WHERE chat_id = ?1
           ORDER BY created_at, repository_id"#,
        chat_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ChatPullRequest::try_from)
    .collect()
}

/// The pull requests of every chat in `chat_ids_json` (a JSON array of ids), oldest first.
pub(crate) async fn pull_requests_of(
    conn: &mut SqliteConnection,
    chat_ids_json: &str,
) -> Result<Vec<(String, ChatPullRequest)>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT chat_id AS "chat_id!", repository_id AS "repository_id!", url AS "url!", number,
                  merged_at
           FROM chat_pull_requests
           WHERE chat_id IN (SELECT value FROM json_each(?1))
           ORDER BY created_at, repository_id"#,
        chat_ids_json,
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let pull_request = ChatPullRequest::try_from(PullRequestRow {
                repository_id: row.repository_id,
                url: row.url,
                number: row.number,
                merged_at: row.merged_at,
            })?;
            Ok((row.chat_id, pull_request))
        })
        .collect()
}

/// Insert or replace the row for `(chat, repository)`; true when it is new or its address changed.
/// A new address is a new pull request, so it clears the recorded merge.
async fn upsert_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
    repository_id: &str,
    url: &str,
    number: Option<i64>,
) -> Result<bool, StoreError> {
    let now = UnixMillis::now().0;
    let before = sqlx::query_scalar!(
        "SELECT url FROM chat_pull_requests WHERE chat_id = ?1 AND repository_id = ?2",
        chat_id,
        repository_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO chat_pull_requests (chat_id, repository_id, url, number, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT (chat_id, repository_id) DO UPDATE SET
             merged_at = CASE WHEN url = excluded.url THEN merged_at END,
             url = excluded.url,
             number = excluded.number,
             updated_at = excluded.updated_at",
        chat_id,
        repository_id,
        url,
        number,
        now,
    )
    .execute(conn)
    .await?;
    Ok(before.as_deref() != Some(url))
}

/// The repository a pull request at `url` belongs to among the chat's targets: the one whose
/// remote the URL sits under, else the first target's. `None` when no target resolves.
async fn repository_for_url(
    conn: &mut SqliteConnection,
    targets_json: &str,
    url: &str,
) -> Result<Option<String>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT repositories.id AS "id!", repositories.remote_url
           FROM json_each(?1) AS target
           JOIN repository_checkouts ON repository_checkouts.id = target.value
           JOIN repositories ON repositories.id = repository_checkouts.repository_id
           ORDER BY target.key"#,
        targets_json,
    )
    .fetch_all(conn)
    .await?;
    let lower = url.to_ascii_lowercase();
    let under_remote = rows.iter().find(|row| {
        row.remote_url.as_deref().is_some_and(|remote| {
            let remote = remote.trim_end_matches('/').to_ascii_lowercase();
            lower
                .strip_prefix(&remote)
                .is_some_and(|rest| rest.starts_with('/'))
        })
    });
    Ok(under_remote
        .or_else(|| rows.first())
        .map(|row| row.id.clone()))
}

impl Store {
    /// A chat's pull requests, oldest first.
    pub async fn chat_pull_requests(
        &self,
        chat_id: ChatId,
    ) -> Result<Vec<ChatPullRequest>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        pull_requests_in(&mut conn, &chat_id.to_string()).await
    }

    /// Record the pull request `url` (and its `number`, when known) the chat opened in
    /// `repository_id`, replacing an earlier one there. Records a `prOpened` feed event when the
    /// address is new, and publishes the chat as changed. Returns the stored row.
    ///
    /// # Errors
    /// `NotFound` for an unknown chat or repository.
    pub async fn upsert_chat_pull_request(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        url: &str,
        number: Option<i64>,
    ) -> Result<ChatPullRequest, StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        let mut tx = self.begin().await?;
        if get_chat_in(&mut tx, &chat).await?.is_none() {
            return Err(StoreError::NotFound("chat"));
        }
        let known = sqlx::query_scalar!("SELECT 1 FROM repositories WHERE id = ?1", repository)
            .fetch_optional(&mut *tx)
            .await?;
        if known.is_none() {
            return Err(StoreError::NotFound("repository"));
        }
        let changed = upsert_in(&mut tx, &chat, &repository, url, number).await?;
        let stored = pull_requests_in(&mut tx, &chat)
            .await?
            .into_iter()
            .find(|pull_request| pull_request.repository_id == repository_id)
            .ok_or(StoreError::NotFound("pull request"))?;
        if changed {
            crate::events::record_feed(
                &mut tx,
                &FeedItem::PrOpened {
                    chat_id,
                    url: url.to_owned(),
                },
                UnixMillis::now(),
            )
            .await?;
        }
        tx.commit().await?;
        self.publish_chat_changed(chat_id).await;
        Ok(stored)
    }

    /// Record the pull request the chat's agent opened, replacing the earlier one in the same
    /// repository. The repository is the one among the chat's targets whose remote the URL sits
    /// under, else the first target's; a chat with no registered target keeps no record. Leaves
    /// `updated_at` alone. Only when the address changed does it publish the chat change and
    /// record a `prOpened` feed event.
    pub async fn set_chat_pr_url(&self, id: ChatId, pr_url: &str) -> Result<Chat, StoreError> {
        let key = id.to_string();
        let mut tx = self.begin().await?;
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        let targets = serde_json::to_string(&chat.targets).map_err(StoreError::corrupt)?;
        let Some(repository) = repository_for_url(&mut tx, &targets, pr_url).await? else {
            return Ok(chat);
        };
        let changed = upsert_in(&mut tx, &key, &repository, pr_url, None).await?;
        if changed {
            crate::events::record_feed(
                &mut tx,
                &FeedItem::PrOpened {
                    chat_id: id,
                    url: pr_url.to_owned(),
                },
                UnixMillis::now(),
            )
            .await?;
        }
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        if changed {
            self.publish_chat_changed(id).await;
        }
        Ok(chat)
    }

    /// Chats' pull requests with no recorded merge, last updated at or after `since`, oldest
    /// first: what the `pr_watch` job (OT plan 700f39eb) asks the forge about. Deleted chats are
    /// left out.
    pub async fn unmerged_chat_pull_requests(
        &self,
        since: UnixMillis,
    ) -> Result<Vec<UnmergedChatPullRequest>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT chat_pull_requests.chat_id AS "chat_id!",
                      chat_pull_requests.repository_id AS "repository_id!",
                      chat_pull_requests.url AS "url!", chat_pull_requests.number
               FROM chat_pull_requests
               JOIN chats ON chats.id = chat_pull_requests.chat_id
               WHERE chat_pull_requests.merged_at IS NULL
                 AND chat_pull_requests.updated_at >= ?1
                 AND chats.deleted_at IS NULL
               ORDER BY chat_pull_requests.updated_at, chat_pull_requests.chat_id,
                        chat_pull_requests.repository_id"#,
            since.0,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(UnmergedChatPullRequest {
                    chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
                    repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
                    url: row.url,
                    number: row.number,
                })
            })
            .collect()
    }

    /// Record that the chat's pull request in `repository_id` merged at `at`. Once only, and only
    /// while the row still holds `url`: a row since replaced by another pull request, or whose
    /// merge is already recorded, is left alone. Publishes the chat as changed when this call
    /// recorded the merge, and returns whether it did.
    pub async fn set_chat_pr_merged(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        url: &str,
        at: UnixMillis,
    ) -> Result<bool, StoreError> {
        let (chat, repository) = (chat_id.to_string(), repository_id.to_string());
        let done = sqlx::query!(
            "UPDATE chat_pull_requests SET merged_at = ?4
             WHERE chat_id = ?1 AND repository_id = ?2 AND url = ?3 AND merged_at IS NULL",
            chat,
            repository,
            url,
            at.0,
        )
        .execute(&self.pool)
        .await?;
        let recorded = done.rows_affected() == 1;
        if recorded {
            self.publish_chat_changed(chat_id).await;
        }
        Ok(recorded)
    }
}

/// A chat's pull request the forge has not yet been seen to merge (OT plan 700f39eb).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnmergedChatPullRequest {
    pub chat_id: ChatId,
    pub repository_id: RepositoryId,
    pub url: String,
    pub number: Option<i64>,
}

/// Copy `source`'s pull requests onto `target` (a fork keeps the links of the chat it came from).
/// Part of the caller's transaction.
pub(crate) async fn copy_pull_requests_in(
    conn: &mut SqliteConnection,
    source: &str,
    target: &str,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO chat_pull_requests
             (chat_id, repository_id, url, number, merged_at, created_at, updated_at)
         SELECT ?2, repository_id, url, number, merged_at, created_at, updated_at
         FROM chat_pull_requests WHERE chat_id = ?1",
        source,
        target,
    )
    .execute(conn)
    .await?;
    Ok(())
}
