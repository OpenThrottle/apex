//! A chat's agent sessions (plan 01a2344c): `chat_sessions`, in order.
//!
//! The latest row is the session the next turn resumes; [`Chat::resume_session_id`] is derived
//! from it. `/clear`, `/compact` and a restart end it and begin the next with
//! [`Store::begin_agent_session`], which appends an `agentSessionStarted` chat event in the same
//! transaction so subscribers draw the divider live and `chat.turns` replays it.
//!
//! [`Chat::resume_session_id`]: ot_api::domain::Chat::resume_session_id

use ot_api::domain::{
    AgentSession, AgentSessionEnd, ChatEvent, ChatId, ChatTurn, NewChatTurn, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::chat_hub::{KIND_AGENT_SESSION_STARTED, KIND_TURN_ADDED};
use crate::chats::{
    append_turn_in, chat_running_in, get_chat_in, insert_chat_event_in, mark_app_sent_in,
    turn_event_in,
};
use crate::{Store, StoreError};

struct SessionRow {
    chat_id: String,
    seq: i64,
    session_id: Option<String>,
    after_turn_seq: i64,
    started_at: i64,
    ended_at: Option<i64>,
    end_reason: Option<String>,
    summary: Option<String>,
    compact_turn_seq: Option<i64>,
    driver: String,
}

impl TryFrom<SessionRow> for AgentSession {
    type Error = StoreError;

    fn try_from(row: SessionRow) -> Result<Self, StoreError> {
        Ok(Self {
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            seq: row.seq,
            session_id: row.session_id,
            after_turn_seq: row.after_turn_seq,
            started_at: UnixMillis(row.started_at),
            ended_at: row.ended_at.map(UnixMillis),
            end_reason: row
                .end_reason
                .map(|reason| reason.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            summary: row.summary,
            compact_turn_seq: row.compact_turn_seq,
            driver: row.driver,
        })
    }
}

/// Every session of a chat, oldest first.
pub(crate) async fn agent_sessions_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<Vec<AgentSession>, StoreError> {
    sqlx::query_as!(
        SessionRow,
        r#"SELECT chat_id AS "chat_id!", seq AS "seq!", session_id,
                  after_turn_seq AS "after_turn_seq!", started_at AS "started_at!", ended_at,
                  end_reason, summary, compact_turn_seq, driver AS "driver!"
           FROM chat_sessions WHERE chat_id = ?1 ORDER BY seq"#,
        chat_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(AgentSession::try_from)
    .collect()
}

/// The chat's open session, the first one written now when it has none yet.
async fn latest_in(conn: &mut SqliteConnection, chat_id: &str) -> Result<AgentSession, StoreError> {
    if let Some(latest) = agent_sessions_in(conn, chat_id).await?.pop() {
        return Ok(latest);
    }
    let now = UnixMillis::now().0;
    sqlx::query!(
        "INSERT INTO chat_sessions (chat_id, seq, after_turn_seq, started_at, driver)
         SELECT ?1, 1, 0, ?2, driver FROM chats WHERE id = ?1",
        chat_id,
        now,
    )
    .execute(&mut *conn)
    .await?;
    agent_sessions_in(conn, chat_id)
        .await?
        .pop()
        .ok_or(StoreError::NotFound("chat session"))
}

impl Store {
    /// Every agent session of a chat, oldest first; empty for a chat whose agent never started.
    pub async fn agent_sessions(&self, chat_id: ChatId) -> Result<Vec<AgentSession>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        agent_sessions_in(&mut conn, &chat_id.to_string()).await
    }

    /// Record the driver's session id the next turn resumes, on the chat's open session (its first,
    /// written now, when it has none), and end a fork's wait: the session it forked from is no
    /// longer needed. Leaves `updated_at` alone.
    pub async fn set_chat_resume_session(
        &self,
        id: ChatId,
        session_id: &str,
    ) -> Result<(), StoreError> {
        // Autocommit statements, no transaction: this runs mid-turn, on every `SessionStarted`,
        // and must not wait behind another writer's `BEGIN IMMEDIATE`. Each statement is atomic,
        // and the open session is only ever the chat's highest `seq`.
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let changed = sqlx::query!("UPDATE chats SET fork_session_id = NULL WHERE id = ?1", id,)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("chat"));
        }
        sqlx::query!(
            "INSERT INTO chat_sessions (chat_id, seq, session_id, after_turn_seq, started_at, driver)
             SELECT ?1, 1, ?2, 0, ?3, driver FROM chats
             WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM chat_sessions WHERE chat_id = ?1)",
            id,
            session_id,
            now,
        )
        .execute(&self.pool)
        .await?;
        sqlx::query!(
            "UPDATE chat_sessions SET session_id = ?2
             WHERE chat_id = ?1
               AND seq = (SELECT MAX(seq) FROM chat_sessions WHERE chat_id = ?1)",
            id,
            session_id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// End the chat's open session for `reason` and begin the next, returning `(ended, started)`.
    ///
    /// The new session begins after the chat's last turn that is not `QUEUED`, so a queued
    /// follow-up runs in it. It resumes nothing unless `carry_session` (a restart: the same driver
    /// session, in a new process), and holds `summary` when a compaction began it. Without
    /// `carry_session` a fork that has not run yet forgets its source session too. A chat whose
    /// agent never started gets an empty first session, ended at once, so the divider still has
    /// something to follow. Appends an `agentSessionStarted` event in the same transaction and
    /// publishes it after the commit. Leaves `updated_at` alone. Refused (`Invalid`) while a turn of
    /// the chat is in flight: the session would change under it.
    pub async fn begin_agent_session(
        &self,
        chat_id: ChatId,
        reason: AgentSessionEnd,
        carry_session: bool,
        summary: Option<&str>,
    ) -> Result<(AgentSession, AgentSession), StoreError> {
        self.next_agent_session(chat_id, reason, carry_session, summary, true, None, None)
            .await
    }

    /// Move the chat to another agent: set its driver to `driver`, end the open session as
    /// `switched` and begin one under the new driver, which resumes nothing. Returns
    /// `(ended, started)` like [`Store::begin_agent_session`], with the same event and the same
    /// refusal while a turn is in flight. The caller has already checked the new driver against
    /// the chat's settings.
    pub async fn switch_agent_session(
        &self,
        chat_id: ChatId,
        driver: &str,
    ) -> Result<(AgentSession, AgentSession), StoreError> {
        self.next_agent_session(
            chat_id,
            AgentSessionEnd::Switched,
            false,
            None,
            true,
            Some(driver),
            None,
        )
        .await
    }

    /// End the chat's open session as `compacted` and begin the next, from inside the turn that
    /// compacted it: as [`Store::begin_agent_session`] without the in-flight refusal (that turn is
    /// the one in flight, and it belongs to the session that ends). `carry_session` for a native
    /// compaction (the CLI goes on under the same id); `summary` seeds the next session.
    pub async fn compact_agent_session(
        &self,
        chat_id: ChatId,
        carry_session: bool,
        summary: Option<&str>,
    ) -> Result<(AgentSession, AgentSession), StoreError> {
        self.next_agent_session(
            chat_id,
            AgentSessionEnd::Compacted,
            carry_session,
            summary,
            false,
            None,
            None,
        )
        .await
    }

    /// End the chat's open session as `contextFull` and begin one that resumes nothing, from
    /// inside the turn whose run overflowed the model's context window (so, like a compaction,
    /// without the in-flight refusal). With `retry_turn` (that turn's `seq`, which is being run
    /// again) the new session begins right before it, so the divider is drawn above the answer;
    /// without, it begins after the turn, which stays failed, and the next one runs in it.
    pub async fn start_session_after_overflow(
        &self,
        chat_id: ChatId,
        retry_turn: Option<i64>,
    ) -> Result<(AgentSession, AgentSession), StoreError> {
        self.next_agent_session(
            chat_id,
            AgentSessionEnd::ContextFull,
            false,
            None,
            false,
            None,
            retry_turn,
        )
        .await
    }

    /// `chat.compact`: send `new` as the turn that compacts the chat's open session and mark it on
    /// the session, in one transaction. Refused (`Invalid`) while a turn is in flight and when the
    /// chat has no agent session to compact. The turn runs now.
    pub async fn send_compact_turn(&self, new: NewChatTurn) -> Result<ChatTurn, StoreError> {
        let chat_id = new.chat_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let chat = get_chat_in(&mut tx, &chat_id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        if chat.archived_at.is_some() {
            return Err(crate::error::Refusal::ChatArchived { chat_id: chat.id }.into());
        }
        if chat_running_in(&mut tx, &chat_id).await? {
            return Err(StoreError::Invalid(
                "a turn is in flight; wait for it or cancel it first".to_owned(),
            ));
        }
        if chat.resume_session_id.is_none() {
            return Err(StoreError::Invalid(
                "the chat has no agent session to compact yet".to_owned(),
            ));
        }
        let latest = latest_in(&mut tx, &chat_id).await?;
        let mut turn = append_turn_in(&self.secrets, &mut tx, &new, true, None).await?;
        mark_app_sent_in(&mut tx, &mut turn).await?;
        sqlx::query!(
            "UPDATE chat_sessions SET compact_turn_seq = ?3 WHERE chat_id = ?1 AND seq = ?2",
            chat_id,
            latest.seq,
            turn.seq,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE chats SET unsettled_at = CASE WHEN settled_at IS NOT NULL
                                                      OR snoozed_at IS NOT NULL THEN ?2
                                                  ELSE unsettled_at END,
                              settled_at = NULL, settled_by = NULL,
                              snoozed_at = NULL, snoozed_until = NULL, unread = 0
             WHERE id = ?1",
            chat_id,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_ADDED, &turn).await?;
        tx.commit().await?;
        self.wake_jobs();
        self.chat_hub.publish_event(event);
        self.publish_turn_changed(turn.chat_id).await;
        Ok(turn)
    }

    #[allow(clippy::too_many_arguments)]
    async fn next_agent_session(
        &self,
        chat_id: ChatId,
        reason: AgentSessionEnd,
        carry_session: bool,
        summary: Option<&str>,
        refuse_in_flight: bool,
        new_driver: Option<&str>,
        before_turn: Option<i64>,
    ) -> Result<(AgentSession, AgentSession), StoreError> {
        let id = chat_id.to_string();
        let mut tx = self.begin().await?;
        if get_chat_in(&mut tx, &id).await?.is_none() {
            return Err(StoreError::NotFound("chat"));
        }
        if refuse_in_flight && chat_running_in(&mut tx, &id).await? {
            return Err(StoreError::Invalid(
                "a turn is in flight; wait for it or cancel it first".to_owned(),
            ));
        }
        // A session begun since an edit is one an undo could not put back.
        crate::chat_edit::end_edit_undo_in(&mut tx, &id).await?;
        let (ended, started, event) = next_agent_session_in(
            &self.secrets,
            &mut tx,
            &id,
            reason,
            carry_session,
            summary,
            new_driver,
            before_turn,
        )
        .await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        self.publish_chat_changed(chat_id).await;
        Ok((ended, started))
    }
}

/// [`Store::begin_agent_session`]'s writes on the caller's transaction, with the
/// `agentSessionStarted` event to publish once it commits.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn next_agent_session_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    id: &str,
    reason: AgentSessionEnd,
    carry_session: bool,
    summary: Option<&str>,
    new_driver: Option<&str>,
    before_turn: Option<i64>,
) -> Result<(AgentSession, AgentSession, ChatEvent), StoreError> {
    // The open session is read first, so a chat that never ran has its first one written under
    // the driver it had until now.
    let latest = latest_in(conn, id).await?;
    if let Some(driver) = new_driver {
        sqlx::query!("UPDATE chats SET driver = ?2 WHERE id = ?1", id, driver)
            .execute(&mut *conn)
            .await?;
    }
    let now = UnixMillis::now().0;
    let end_reason = reason.as_str();
    sqlx::query!(
        "UPDATE chat_sessions SET ended_at = ?3, end_reason = ?4
             WHERE chat_id = ?1 AND seq = ?2",
        id,
        latest.seq,
        now,
        end_reason,
    )
    .execute(&mut *conn)
    .await?;
    let latest_turn_seq = sqlx::query_scalar!(
        r#"SELECT COALESCE(MAX(seq), 0) AS "seq!: i64" FROM chat_turns
               WHERE chat_id = ?1 AND status != 'QUEUED' AND rewound_by IS NULL"#,
        id,
    )
    .fetch_one(&mut *conn)
    .await?;
    // A session that begins inside a turn (an overflow retry) starts right before it.
    let after_turn_seq = before_turn.map_or(latest_turn_seq, |seq| (seq - 1).max(0));
    let next = latest.seq + 1;
    let scrubber = crate::chats::scrubber_of(secrets, id);
    let summary = summary.map(|text| match &scrubber {
        Some(scrubber) => scrubber.text(text),
        None => text.into(),
    });
    let carried = latest.session_id.as_deref().filter(|_| carry_session);
    sqlx::query!(
        "INSERT INTO chat_sessions (chat_id, seq, session_id, after_turn_seq, started_at,
                                        summary, driver)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, driver FROM chats WHERE id = ?1",
        id,
        next,
        carried,
        after_turn_seq,
        now,
        summary,
    )
    .execute(&mut *conn)
    .await?;
    // A fork that has not run yet would otherwise fork its source's context back in.
    if !carry_session {
        sqlx::query!("UPDATE chats SET fork_session_id = NULL WHERE id = ?1", id)
            .execute(&mut *conn)
            .await?;
    }
    let mut sessions = agent_sessions_in(conn, id).await?;
    let started = sessions.pop().ok_or(StoreError::NotFound("chat session"))?;
    let ended = sessions.pop().ok_or(StoreError::NotFound("chat session"))?;
    let payload = serde_json::json!({ "ended": ended, "started": started });
    let event = insert_chat_event_in(
        secrets,
        conn,
        id,
        None,
        KIND_AGENT_SESSION_STARTED,
        &payload,
    )
    .await?;
    Ok((ended, started, event))
}
