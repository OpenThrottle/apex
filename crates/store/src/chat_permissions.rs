//! Tool-permission requests of a chat turn (plan decisions 4 and 6): recorded when the agent asks,
//! answered once, and read back while pending.
//!
//! Every change also appends the matching chat event (`permissionRequested` /
//! `permissionResolved`) in the same transaction, so the request and its answer are replayed to
//! subscribers and by `chat.turns` like any other event, and the table is only what makes an
//! answer once-only and checkable.
//!
//! # Settled turns
//!
//! A user can answer only while the turn is `RUNNING` ([`Refusal::PermissionTurnSettled`]
//! otherwise). The runner's own resolutions (`Cancel`, `Interrupted`) are allowed whatever the
//! turn's status, so it can resolve the pending request before or after it settles the turn; both
//! still fail with [`Refusal::PermissionAlreadyAnswered`] when the request is already answered.

use ot_api::domain::{
    ChatAgentEvent, ChatTurnId, PermissionAnswer, PermissionRequest, PermissionResolvedBy,
    TurnStatus, UnixMillis,
};

use crate::chats::{get_turn_in, insert_chat_event_in};
use crate::{Refusal, Store, StoreError};

struct RequestRow {
    turn_id: String,
    request_id: String,
    tool: String,
    input_json: String,
    description: Option<String>,
    blocked_path: Option<String>,
    requested_at: i64,
    decision: Option<String>,
    deny_message: Option<String>,
    decided_by: Option<String>,
    decided_at: Option<i64>,
}

impl TryFrom<RequestRow> for PermissionRequest {
    type Error = StoreError;

    fn try_from(row: RequestRow) -> Result<Self, StoreError> {
        let answer = match row.decision.as_deref() {
            None => None,
            Some("allow") => Some(PermissionAnswer::Allow),
            Some("deny") => Some(PermissionAnswer::Deny {
                message: row.deny_message,
            }),
            Some(other) => return Err(StoreError::corrupt(format!("permission decision {other}"))),
        };
        Ok(Self {
            turn_id: row.turn_id.parse().map_err(StoreError::corrupt)?,
            request_id: row.request_id,
            tool: row.tool,
            input: serde_json::from_str(&row.input_json).map_err(StoreError::corrupt)?,
            description: row.description,
            blocked_path: row.blocked_path,
            requested_at: UnixMillis(row.requested_at),
            answer,
            decided_by: row
                .decided_by
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(StoreError::corrupt)?,
            decided_at: row.decided_at.map(UnixMillis),
        })
    }
}

async fn get_request_in(
    conn: &mut sqlx::SqliteConnection,
    turn_id: &str,
    request_id: &str,
) -> Result<Option<PermissionRequest>, StoreError> {
    sqlx::query_as!(
        RequestRow,
        r#"SELECT turn_id AS "turn_id!", request_id AS "request_id!", tool AS "tool!",
                  input_json AS "input_json!", description, blocked_path,
                  requested_at AS "requested_at!", decision, deny_message, decided_by, decided_at
           FROM chat_permission_requests WHERE turn_id = ?1 AND request_id = ?2"#,
        turn_id,
        request_id,
    )
    .fetch_optional(conn)
    .await?
    .map(PermissionRequest::try_from)
    .transpose()
}

impl Store {
    /// Record that the agent of the running turn `turn_id` asks before using `tool`, and append a
    /// `permissionRequested` event. The turn must be `RUNNING`, and `request_id` new to it.
    pub async fn record_permission_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        tool: &str,
        input: &serde_json::Value,
        description: Option<&str>,
        blocked_path: Option<&str>,
    ) -> Result<PermissionRequest, StoreError> {
        let turn_key = turn_id.to_string();
        let input_json = input.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &turn_key)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.status != TurnStatus::Running {
            return Err(StoreError::Invalid(format!(
                "the turn is {}, so it cannot ask for permission",
                turn.status
            )));
        }
        if get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .is_some()
        {
            return Err(StoreError::Invalid(format!(
                "permission request {request_id} is already recorded"
            )));
        }
        sqlx::query!(
            "INSERT INTO chat_permission_requests
                 (turn_id, request_id, tool, input_json, description, blocked_path, requested_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            turn_key,
            request_id,
            tool,
            input_json,
            description,
            blocked_path,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let event = ChatAgentEvent::PermissionRequested {
            request_id: request_id.to_owned(),
            tool: tool.to_owned(),
            input: input.clone(),
            description: description.map(str::to_owned),
            blocked_path: blocked_path.map(str::to_owned),
        };
        let stored = insert_chat_event_in(
            &mut tx,
            &turn.chat_id.to_string(),
            Some(&turn_key),
            event.kind(),
            &serde_json::to_value(&event).map_err(StoreError::corrupt)?,
        )
        .await?;
        let request = get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .ok_or(StoreError::NotFound("permission request"))?;
        tx.commit().await?;
        self.chat_hub.publish_event(stored);
        Ok(request)
    }

    /// Answer a pending permission request, once, and append a `permissionResolved` event.
    ///
    /// Errors: `NotFound("permission request")` when the turn has no such request;
    /// [`Refusal::PermissionAlreadyAnswered`] when it already has its answer;
    /// [`Refusal::PermissionTurnSettled`] when `by` is [`PermissionResolvedBy::User`] and the turn
    /// is not `RUNNING`. The runner's own `Cancel` and `Interrupted` resolutions are allowed on a
    /// turn in any status (see the module docs).
    pub async fn answer_permission_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        answer: PermissionAnswer,
        by: PermissionResolvedBy,
    ) -> Result<PermissionRequest, StoreError> {
        let turn_key = turn_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &turn_key)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let existing = get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .ok_or(StoreError::NotFound("permission request"))?;
        if existing.answer.is_some() {
            return Err(Refusal::PermissionAlreadyAnswered {
                turn_id,
                request_id: request_id.to_owned(),
            }
            .into());
        }
        if by == PermissionResolvedBy::User && turn.status != TurnStatus::Running {
            return Err(Refusal::PermissionTurnSettled { turn_id }.into());
        }
        let decision = answer.as_str();
        let deny_message = match &answer {
            PermissionAnswer::Deny { message } => message.as_deref(),
            PermissionAnswer::Allow => None,
        };
        let decided_by = by.as_str();
        let updated = sqlx::query!(
            "UPDATE chat_permission_requests
             SET decision = ?3, deny_message = ?4, decided_by = ?5, decided_at = ?6
             WHERE turn_id = ?1 AND request_id = ?2 AND decision IS NULL",
            turn_key,
            request_id,
            decision,
            deny_message,
            decided_by,
            now,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(Refusal::PermissionAlreadyAnswered {
                turn_id,
                request_id: request_id.to_owned(),
            }
            .into());
        }
        let event = ChatAgentEvent::PermissionResolved {
            request_id: request_id.to_owned(),
            decision: answer,
            by,
        };
        let stored = insert_chat_event_in(
            &mut tx,
            &turn.chat_id.to_string(),
            Some(&turn_key),
            event.kind(),
            &serde_json::to_value(&event).map_err(StoreError::corrupt)?,
        )
        .await?;
        let request = get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .ok_or(StoreError::NotFound("permission request"))?;
        tx.commit().await?;
        self.chat_hub.publish_event(stored);
        Ok(request)
    }

    /// The oldest unanswered permission request of a turn, if any.
    pub async fn pending_permission_request(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<PermissionRequest>, StoreError> {
        let turn_key = turn_id.to_string();
        sqlx::query_as!(
            RequestRow,
            r#"SELECT turn_id AS "turn_id!", request_id AS "request_id!", tool AS "tool!",
                      input_json AS "input_json!", description, blocked_path,
                      requested_at AS "requested_at!", decision, deny_message, decided_by,
                      decided_at
               FROM chat_permission_requests
               WHERE turn_id = ?1 AND decision IS NULL
               ORDER BY requested_at, request_id
               LIMIT 1"#,
            turn_key,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(PermissionRequest::try_from)
        .transpose()
    }

    /// One permission request of a turn, answered or not.
    pub async fn get_permission_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
    ) -> Result<Option<PermissionRequest>, StoreError> {
        let turn_key = turn_id.to_string();
        let mut conn = self.pool.acquire().await?;
        get_request_in(&mut conn, &turn_key, request_id).await
    }
}
