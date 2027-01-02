//! Steering a running turn (plan 01a29437): a queued message is marked with the running turn it
//! is for (`chat_turns.steer_into`). The runner hands it to the agent; once the agent has it, the
//! message leaves the queue and becomes a `steered` event of the running turn, in one
//! transaction. A turn that ends first clears the mark, so the message is delivered once: into
//! the running turn, or later from the queue.

use ot_api::domain::{AutomationId, ChatAgentEvent, ChatTurn, ChatTurnId, TurnStatus, UnixMillis};
use sqlx::SqliteConnection;

use crate::chat_hub::{KIND_TURN_REMOVED, KIND_TURN_UPDATED};
use crate::chats::{get_turn_in, insert_chat_event_in, turn_event_in};
use crate::events::record_change;
use crate::{Change, Store, StoreError};

/// What `attachments.answer_request_id` holds for a steered message's files: they belong to the
/// running turn, but its prompt did not send them.
const STEERED_FILES: &str = "steered";

impl Store {
    /// Mark the waiting turn `queued` as going into the running turn `running` of the same chat.
    /// Marking it again for the same turn changes nothing.
    pub async fn request_steer(
        &self,
        queued: ChatTurnId,
        running: ChatTurnId,
    ) -> Result<ChatTurn, StoreError> {
        let id = queued.to_string();
        let into = running.to_string();
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE chat_turns SET steer_into = ?2
             WHERE id = ?1 AND status = 'QUEUED' AND job_id IS NULL
               AND (steer_into IS NULL OR steer_into = ?2)
               AND EXISTS (SELECT 1 FROM chat_turns r
                           WHERE r.id = ?2 AND r.chat_id = chat_turns.chat_id
                             AND r.status = 'RUNNING' AND r.cancel_requested_at IS NULL)",
            id,
            into,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::Invalid(
                "only a waiting message can be steered, into a turn that is running".to_owned(),
            ));
        }
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        Ok(turn)
    }

    /// The messages marked for the running turn `running`, in queue order.
    pub async fn pending_steers(&self, running: ChatTurnId) -> Result<Vec<ChatTurn>, StoreError> {
        let running = running.to_string();
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chat_turns
               WHERE steer_into = ?1 AND status = 'QUEUED' ORDER BY seq"#,
            running,
        )
        .fetch_all(self.pool())
        .await?;
        let mut conn = self.pool.acquire().await?;
        let mut turns = Vec::with_capacity(ids.len());
        for id in ids {
            turns.extend(get_turn_in(&mut conn, &id).await?);
        }
        Ok(turns)
    }

    /// The agent did not take `queued`: it waits in the queue again.
    pub async fn release_steer(&self, queued: ChatTurnId) -> Result<(), StoreError> {
        let id = queued.to_string();
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE chat_turns SET steer_into = NULL WHERE id = ?1 AND steer_into IS NOT NULL",
            id,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(());
        }
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        Ok(())
    }

    /// The agent has `queued`: append it to the running turn `running`'s history, move its files
    /// there and take it off the queue. `false`, and nothing changes, when it was not marked for
    /// that turn (it was taken already).
    pub async fn take_steer(
        &self,
        queued: ChatTurnId,
        running: ChatTurnId,
    ) -> Result<bool, StoreError> {
        let id = queued.to_string();
        let into = running.to_string();
        let mut tx = self.begin().await?;
        let marked = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                              WHERE id = ?1 AND steer_into = ?2 AND status = 'QUEUED')
                      AS "marked!: bool""#,
            id,
            into,
        )
        .fetch_one(&mut *tx)
        .await?;
        if !marked {
            return Ok(false);
        }
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let steered = ChatAgentEvent::Steered {
            message_id: turn.id,
            text: turn.prompt.clone(),
            attachments: turn.attachments.clone(),
        };
        let payload = serde_json::to_value(&steered).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "UPDATE attachments SET turn_id = ?2, answer_request_id = ?3 WHERE turn_id = ?1",
            id,
            into,
            STEERED_FILES,
        )
        .execute(&mut *tx)
        .await?;
        let chat_id = turn.chat_id.to_string();
        let added = insert_chat_event_in(
            &self.secrets,
            &mut tx,
            &chat_id,
            Some(&into),
            steered.kind(),
            &payload,
        )
        .await?;
        // An automation run whose prompt this was now follows the turn it joined, and settles with it.
        let at = UnixMillis::now();
        let joined = sqlx::query_scalar!(
            r#"UPDATE automation_runs
               SET turn_id = ?2, status = 'RUNNING', started_at = COALESCE(started_at, ?3)
               WHERE turn_id = ?1 AND status = 'QUEUED'
               RETURNING automation_id AS "automation_id!""#,
            id,
            into,
            at.0,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let run_change = match joined {
            Some(automation) => {
                let automation: AutomationId = automation.parse().map_err(StoreError::corrupt)?;
                Some(record_change(&mut tx, Change::AutomationRunChanged(automation), at).await?)
            }
            None => None,
        };
        sqlx::query!("DELETE FROM chat_turns WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        let removed = turn_event_in(&self.secrets, &mut tx, KIND_TURN_REMOVED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(added);
        self.chat_hub.publish_event(removed);
        self.publish_changes(run_change);
        Ok(true)
    }
}

/// Put the messages marked for the settled turn `running` back in the queue, on the transaction
/// that settles it; returns the events to publish once it commits.
pub(crate) async fn release_steers_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    running: &str,
) -> Result<Vec<ot_api::domain::ChatEvent>, StoreError> {
    let ids = sqlx::query_scalar!(
        r#"UPDATE chat_turns SET steer_into = NULL WHERE steer_into = ?1 RETURNING id AS "id!""#,
        running,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut events = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(turn) = get_turn_in(conn, &id).await?
            && turn.status == TurnStatus::Queued
        {
            events.push(turn_event_in(secrets, conn, KIND_TURN_UPDATED, &turn).await?);
        }
    }
    Ok(events)
}
