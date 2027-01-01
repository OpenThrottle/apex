//! What an automation's own runs made (plan a499dbeb, A7), so that it never starts on an issue or a
//! pull request of its own: the threads that are its, the worktrees they worked in, and what they
//! linked, filed or printed. The service weighs the signs.
//!
//! A run started on an item, because a person ran the automation on it, is no sign that it opened that
//! item, so such runs and their threads are left out throughout (`item_ref`). A subject its script set is
//! no such thing: a script may well name the issue it has just filed.

use ot_api::domain::{AutomationId, Checkout, RepositoryId, UnixMillis};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// How far the services' clocks may be ahead of ours.
const CLOCK_SLACK_MS: i64 = 5 * 60 * 1000;

/// An item to look for among an automation's own work.
#[derive(Clone, Copy, Debug)]
pub struct ItemTrace<'a> {
    /// Its [`ot_api::domain::RunSubject::reference`].
    pub reference: &'a str,
    pub repository_id: RepositoryId,
    pub key: &'a str,
    pub url: &'a str,
    /// By the service's clock.
    pub opened_at: UnixMillis,
    /// By ours.
    pub first_seen_at: UnixMillis,
}

/// Where an automation's runs and their threads worked.
#[derive(Clone, Debug, Default)]
pub struct WorkedIn {
    /// Those still registered.
    pub checkouts: Vec<Checkout>,
    /// The folder of every run, also of one that was cleaned up since.
    pub folders: Vec<String>,
}

/// The ids, as a JSON array, of the automation's threads: those of its runs, those its commands'
/// scripts started, and every thread started from one of them.
async fn own_chats_in(
    conn: &mut SqliteConnection,
    automation: &str,
    about: &str,
) -> Result<String, StoreError> {
    let ids = sqlx::query_scalar!(
        r#"WITH RECURSIVE own (id) AS (
               SELECT id FROM chats WHERE automation_id = ?1
               UNION
               SELECT chat_id FROM automation_runs
               WHERE automation_id = ?1 AND chat_id IS NOT NULL
               UNION
               SELECT c.id FROM chats c JOIN automation_runs r ON r.id = c.command_run_id
               WHERE r.automation_id = ?1 AND r.item_ref IS NOT ?2
               UNION
               SELECT c.id FROM chats c JOIN own ON c.parent_chat_id = own.id
           )
           SELECT id AS "id!: String" FROM own
           WHERE NOT EXISTS (SELECT 1 FROM automation_runs r
                             WHERE r.chat_id = own.id AND r.item_ref = ?2)"#,
        automation,
        about,
    )
    .fetch_all(conn)
    .await?;
    serde_json::to_string(&ids).map_err(StoreError::corrupt)
}

impl Store {
    /// Whether one of the automation's threads filed the item through OpenThrottle, or has it as a
    /// linked pull request. A link the watch made by itself from a branch does not count: the branch
    /// may be the user's.
    pub async fn automation_linked_item(
        &self,
        id: AutomationId,
        item: &ItemTrace<'_>,
    ) -> Result<bool, StoreError> {
        let repository = item.repository_id.to_string();
        let number = item.key.parse::<i64>().ok();
        let mut conn = self.pool.acquire().await?;
        let chats = own_chats_in(&mut conn, &id.to_string(), item.reference).await?;
        let found = if item.reference.starts_with("issue:") {
            sqlx::query_scalar!(
                r#"SELECT EXISTS (
                       SELECT 1 FROM chat_created_issues
                       WHERE repository_id = ?2 AND issue_key = ?3
                         AND chat_id IN (SELECT value FROM json_each(?1))) AS "found!: bool""#,
                chats,
                repository,
                item.key,
            )
            .fetch_one(&mut *conn)
            .await?
        } else {
            sqlx::query_scalar!(
                r#"SELECT EXISTS (
                       SELECT 1 FROM chat_pull_requests
                       WHERE repository_id = ?2 AND branch = ''
                         AND (number = ?3 OR (?4 <> '' AND url = ?4))
                         AND chat_id IN (SELECT value FROM json_each(?1))) AS "found!: bool""#,
                chats,
                repository,
                number,
                item.url,
            )
            .fetch_one(&mut *conn)
            .await?
        };
        Ok(found)
    }

    /// Where the automation's runs and their threads worked.
    pub async fn automation_worked_in(
        &self,
        id: AutomationId,
        item: &ItemTrace<'_>,
    ) -> Result<WorkedIn, StoreError> {
        let automation = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let chats = own_chats_in(&mut conn, &automation, item.reference).await?;
        let checkouts = sqlx::query_scalar!(
            r#"SELECT k.id AS "id!" FROM repository_checkouts k
               WHERE k.id IN (SELECT r.checkout_id FROM automation_runs r
                              WHERE r.automation_id = ?1 AND r.item_ref IS NOT ?3
                              UNION
                              SELECT t.value FROM chats c JOIN json_each(c.targets) t
                              WHERE c.id IN (SELECT value FROM json_each(?2)))
               ORDER BY k.created_at DESC, k.id"#,
            automation,
            chats,
            item.reference,
        )
        .fetch_all(&mut *conn)
        .await?;
        let folders = sqlx::query_scalar!(
            r#"SELECT DISTINCT checkout_path AS "path!" FROM automation_runs
               WHERE automation_id = ?1 AND checkout_path IS NOT NULL AND item_ref IS NOT ?2"#,
            automation,
            item.reference,
        )
        .fetch_all(&mut *conn)
        .await?;
        drop(conn);
        let mut found = WorkedIn {
            checkouts: Vec::with_capacity(checkouts.len()),
            folders,
        };
        for checkout in checkouts {
            let checkout = checkout.parse().map_err(StoreError::corrupt)?;
            found.checkouts.extend(self.get_checkout(checkout).await?);
        }
        Ok(found)
    }

    /// Whether a run of the automation that is still going was going when the item was opened, so
    /// it may be the one that did.
    pub async fn automation_may_have_opened(
        &self,
        id: AutomationId,
        item: &ItemTrace<'_>,
    ) -> Result<bool, StoreError> {
        let automation = id.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM automation_runs
                   WHERE automation_id = ?1 AND status IN ('QUEUED', 'RUNNING', 'WAITING')
                     AND item_ref IS NOT ?2
                     AND (?3 >= started_at OR ?4 > started_at)) AS "found!: bool""#,
            automation,
            item.reference,
            item.opened_at.0,
            item.first_seen_at.0,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the automation printed that holds `text`, in the turns and steps that were going when
    /// the item was opened: replies, tool results (as their events' JSON) and step output.
    pub async fn automation_output_with(
        &self,
        id: AutomationId,
        item: &ItemTrace<'_>,
        text: &str,
    ) -> Result<Vec<String>, StoreError> {
        let automation = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let chats = own_chats_in(&mut conn, &automation, item.reference).await?;
        let latest = item.opened_at.0 - CLOCK_SLACK_MS;
        let mut found = sqlx::query_scalar!(
            r#"SELECT e.payload AS "payload!"
               FROM chat_turns t JOIN chat_events e ON e.chat_id = t.chat_id AND e.turn_id = t.id
               WHERE t.chat_id IN (SELECT value FROM json_each(?1))
                 AND (?2 >= t.started_at OR ?3 > t.started_at)
                 AND (t.finished_at IS NULL OR t.finished_at >= ?4)
                 AND e.kind IN ('text', 'toolResult') AND instr(e.payload, ?5) > 0"#,
            chats,
            item.opened_at.0,
            item.first_seen_at.0,
            latest,
            text,
        )
        .fetch_all(&mut *conn)
        .await?;
        let bytes = text.as_bytes();
        let steps = sqlx::query_scalar!(
            r#"SELECT s.output AS "output!"
               FROM automation_runs r JOIN automation_run_steps s ON s.run_id = r.id
               WHERE r.automation_id = ?1 AND r.item_ref IS NOT ?2
                 AND (?3 >= r.started_at OR ?4 > r.started_at)
                 AND (r.finished_at IS NULL OR r.finished_at >= ?5)
                 AND instr(s.output, ?6) > 0"#,
            automation,
            item.reference,
            item.opened_at.0,
            item.first_seen_at.0,
            latest,
            bytes,
        )
        .fetch_all(&mut *conn)
        .await?;
        found.extend(
            steps
                .iter()
                .map(|output| String::from_utf8_lossy(output).into_owned()),
        );
        Ok(found)
    }

    /// The logs of the automation's commands that were going when the item was opened.
    pub async fn automation_logs_around(
        &self,
        id: AutomationId,
        item: &ItemTrace<'_>,
    ) -> Result<Vec<String>, StoreError> {
        let automation = id.to_string();
        let latest = item.opened_at.0 - CLOCK_SLACK_MS;
        Ok(sqlx::query_scalar!(
            r#"SELECT log_path AS "path!" FROM automation_runs
               WHERE automation_id = ?1 AND item_ref IS NOT ?2 AND log_path IS NOT NULL
                 AND (?3 >= started_at OR ?4 > started_at)
                 AND (finished_at IS NULL OR finished_at >= ?5)"#,
            automation,
            item.reference,
            item.opened_at.0,
            item.first_seen_at.0,
            latest,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
