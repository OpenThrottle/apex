//! What a settled chat still owes (plan 01a2bf50, decisions 12 to 14): its repositories'
//! `stopOnSettle` and `runOnSettle` actions.
//!
//! Every write that takes a chat from active to settled sets `settle_due_at` to the same time as
//! `settled_at`, whoever settled it; settling a settled chat does not. The daemon acts on it once no
//! turn is in flight ([`Store::due_settles`]), and [`Store::claim_settle`] clears it in the
//! transaction that queues the scripts, so each change is acted on once, also across a restart.
//! Because it counts only while it equals `settled_at`, nothing else has to clear it.

use ot_api::domain::{ChatId, CheckoutId, JobId, ProjectActionId, UnixMillis};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::chats::chat_running_in;
use crate::{Store, StoreError};

/// The job that runs one `runOnSettle` action in one worktree. Its worker is alone, so scripts run
/// one at a time across the daemon.
pub const SETTLE_SCRIPT_JOB: &str = "settle_script";

/// One change from active to settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatSettle {
    pub chat_id: ChatId,
    pub settled_at: UnixMillis,
}

/// A `runOnSettle` action to run in a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettleScript {
    pub checkout_id: CheckoutId,
    pub action_id: ProjectActionId,
    pub action_name: String,
}

/// The payload of a [`SETTLE_SCRIPT_JOB`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleScriptPayload {
    pub chat_id: ChatId,
    pub settled_at: UnixMillis,
    pub checkout_id: CheckoutId,
    pub action_id: ProjectActionId,
    pub action_name: String,
    /// Written just before the script starts: a job claimed again with it was cut off by a restart.
    #[serde(default)]
    pub started: bool,
}

/// Whether `settle` is still owed: the chat has been settled since, and no turn is in flight or
/// about to be. After a turn that completed, the runner starts the next queued one a moment later;
/// after any other end the queue waits for the user, and so does not hold this up.
async fn settle_ready_in(
    conn: &mut SqliteConnection,
    settle: ChatSettle,
) -> Result<bool, StoreError> {
    let id = settle.chat_id.to_string();
    let at = settle.settled_at.0;
    let owed = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM chats c
               WHERE c.id = ?1 AND c.settle_due_at = ?2 AND c.settled_at = ?2
                 AND c.deleted_at IS NULL
                 AND NOT (EXISTS (SELECT 1 FROM chat_turns q
                                  WHERE q.chat_id = c.id AND q.status = 'QUEUED')
                          AND coalesce((SELECT t.status FROM chat_turns t
                                        WHERE t.chat_id = c.id AND t.finished_at IS NOT NULL
                                        ORDER BY t.finished_at DESC, t.seq DESC LIMIT 1), '')
                              = 'COMPLETED')
           ) AS "owed!: bool""#,
        id,
        at,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(owed && !chat_running_in(conn, &id).await?)
}

impl Store {
    /// Woken after every chat write, so whoever acts on settled chats looks again.
    #[must_use]
    pub fn settle_wake(&self) -> std::sync::Arc<tokio::sync::Notify> {
        std::sync::Arc::clone(&self.settle_wake)
    }

    /// The settles to act on now, oldest first: still settled, with no turn in flight.
    pub async fn due_settles(&self) -> Result<Vec<ChatSettle>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT id AS "id!", settle_due_at AS "at!" FROM chats
               WHERE settle_due_at IS NOT NULL AND settle_due_at = settled_at
                 AND deleted_at IS NULL
               ORDER BY settle_due_at, id"#
        )
        .fetch_all(&self.pool)
        .await?;
        let mut due = Vec::new();
        if rows.is_empty() {
            return Ok(due);
        }
        let mut conn = self.pool.acquire().await?;
        for row in rows {
            let settle = ChatSettle {
                chat_id: row.id.parse().map_err(StoreError::corrupt)?,
                settled_at: UnixMillis(row.at),
            };
            if settle_ready_in(&mut conn, settle).await? {
                due.push(settle);
            }
        }
        Ok(due)
    }

    /// Take `settle`, once: queue `scripts` to run in this order, after those already waiting.
    /// `false`, and nothing queued, when it is no longer owed (taken, reactivated, or a turn began).
    pub async fn claim_settle(
        &self,
        settle: ChatSettle,
        scripts: &[SettleScript],
    ) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        if !settle_ready_in(&mut tx, settle).await? {
            return Ok(false);
        }
        let id = settle.chat_id.to_string();
        sqlx::query!("UPDATE chats SET settle_due_at = NULL WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        // The claim order is the priority, then the time: the time alone ties within a millisecond.
        let last = sqlx::query_scalar!(
            r#"SELECT max(priority) AS "last?: i64" FROM jobs
               WHERE status IN ('QUEUED', 'RUNNING') AND kind = ?1"#,
            SETTLE_SCRIPT_JOB,
        )
        .fetch_one(&mut *tx)
        .await?;
        let first = last.map_or(0, |last| last + 1);
        for (script, priority) in scripts.iter().zip(first..) {
            let job = JobId::new_v7().to_string();
            let payload = serde_json::to_string(&SettleScriptPayload {
                chat_id: settle.chat_id,
                settled_at: settle.settled_at,
                checkout_id: script.checkout_id,
                action_id: script.action_id,
                action_name: script.action_name.clone(),
                started: false,
            })
            .map_err(StoreError::corrupt)?;
            let now = UnixMillis::now().0;
            sqlx::query!(
                "INSERT INTO jobs (id, kind, payload, priority, run_after, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5)",
                job,
                SETTLE_SCRIPT_JOB,
                payload,
                priority,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        if !scripts.is_empty() {
            self.wake_jobs();
        }
        Ok(true)
    }

    /// Record that the script of `job` is about to start, so it is never run a second time.
    pub async fn mark_settle_script_started(&self, job: JobId) -> Result<(), StoreError> {
        let id = job.to_string();
        sqlx::query!(
            "UPDATE jobs SET payload = json_set(payload, '$.started', json('true')) WHERE id = ?1",
            id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether a settle script is waiting or running in the checkout, or a settle not acted on yet
    /// may still queue one: its folder must stay.
    pub async fn settle_script_open(&self, checkout: CheckoutId) -> Result<bool, StoreError> {
        let id = checkout.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM jobs
                              WHERE status IN ('QUEUED', 'RUNNING') AND kind = ?2
                                AND json_extract(payload, '$.checkoutId') = ?1)
                   OR EXISTS (SELECT 1 FROM chats c
                              WHERE c.settle_due_at IS NOT NULL AND c.settle_due_at = c.settled_at
                                AND c.deleted_at IS NULL
                                AND EXISTS (SELECT 1 FROM json_each(c.targets) j
                                            WHERE j.value = ?1)) AS "open!: bool""#,
            id,
            SETTLE_SCRIPT_JOB,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether anything but `chat` still works in the checkout: another chat that is neither
    /// settled, archived nor deleted (a snoozed one comes back, so it counts), a resting one with a
    /// turn in flight there, or a plan run that has not settled.
    pub async fn checkout_used_by_others(
        &self,
        checkout: CheckoutId,
        chat: ChatId,
    ) -> Result<bool, StoreError> {
        let checkout = checkout.to_string();
        let chat = chat.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM chats c
                              WHERE c.id != ?2 AND c.deleted_at IS NULL AND c.native_subagent = 0
                                AND c.settled_at IS NULL AND c.archived_at IS NULL
                                AND EXISTS (SELECT 1 FROM json_each(c.targets) j
                                            WHERE j.value = ?1))
                   OR EXISTS (SELECT 1 FROM chat_turns t JOIN chats c ON c.id = t.chat_id
                              WHERE t.chat_id != ?2 AND c.native_subagent = 0
                                AND (t.status = 'RUNNING'
                                     OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL))
                                AND (EXISTS (SELECT 1 FROM json_each(c.targets) j
                                             WHERE j.value = ?1)
                                     OR EXISTS (SELECT 1 FROM json_each(t.targets) j
                                                WHERE j.value = ?1)))
                   OR EXISTS (SELECT 1 FROM plan_runs r JOIN repository_checkouts k ON k.id = ?1
                              WHERE r.settled_at IS NULL
                                AND (r.checkout_id = k.id OR r.checkout = k.path)) AS "used!: bool""#,
            checkout,
            chat,
        )
        .fetch_one(&self.pool)
        .await?)
    }
}
