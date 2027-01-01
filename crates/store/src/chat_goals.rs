//! A thread's goal (`/goal`, plan 01a29437). The next goal turn is appended, with its job, in the
//! transaction that settles the turn before it: a restart finds either both or neither, so it
//! never starts a second one.

use ot_api::domain::{
    ChatEvent, ChatGoal, ChatId, ChatTurn, ChatTurnId, GOAL_STALL_TURNS, GoalAction, GoalState,
    GoalVerdict, NewChatTurn, TurnStatus, goal_continuation, goal_verdict,
};
use sqlx::SqliteConnection;

use crate::chat_hub::{KIND_GOAL_CHANGED, KIND_TURN_ADDED, KIND_TURN_REMOVED};
use crate::chats::{
    append_turn_in, get_chat_in, get_turn_in, insert_chat_event_in, mark_app_sent_in, turn_event_in,
};
use crate::{Store, StoreError};

/// How a completed turn ended, for the goal it may be a turn of.
#[derive(Clone, Copy, Debug)]
pub struct TurnReport<'a> {
    /// The agent's final answer.
    pub reply: &'a str,
    /// It called a tool that may have changed something.
    pub changed: bool,
}

struct GoalRow {
    criteria: String,
    state: GoalState,
    reason: Option<String>,
    turns_used: u32,
    turn_limit: u32,
    turn_id: String,
    remaining: Option<String>,
    last_report: Option<String>,
    stalls: u32,
}

impl GoalRow {
    fn goal(&self) -> ChatGoal {
        ChatGoal {
            criteria: self.criteria.clone(),
            state: self.state,
            reason: self.reason.clone(),
            turns_used: self.turns_used,
            turn_limit: self.turn_limit,
        }
    }

    fn stop(&mut self, reason: impl Into<String>) {
        self.state = GoalState::Stopped;
        self.reason = Some(reason.into());
    }
}

async fn load_in(conn: &mut SqliteConnection, chat: &str) -> Result<Option<GoalRow>, StoreError> {
    let row = sqlx::query!(
        r#"SELECT criteria, state, reason, turns_used, turn_limit, turn_id, remaining,
                  last_report, stalls
           FROM chat_goals WHERE chat_id = ?1"#,
        chat,
    )
    .fetch_optional(conn)
    .await?;
    let count = |n: i64| u32::try_from(n).unwrap_or_default();
    row.map(|row| {
        Ok(GoalRow {
            criteria: row.criteria,
            state: row.state.parse().map_err(StoreError::corrupt)?,
            reason: row.reason,
            turns_used: count(row.turns_used),
            turn_limit: count(row.turn_limit),
            turn_id: row.turn_id,
            remaining: row.remaining,
            last_report: row.last_report,
            stalls: count(row.stalls),
        })
    })
    .transpose()
}

/// The `goalChanged` event for the goal as it now is, on the same transaction.
async fn changed_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    chat: &str,
    goal: Option<&ChatGoal>,
) -> Result<ChatEvent, StoreError> {
    let payload = serde_json::json!({ "goal": goal });
    insert_chat_event_in(secrets, conn, chat, None, KIND_GOAL_CHANGED, &payload).await
}

async fn save_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    chat: &str,
    goal: &GoalRow,
) -> Result<ChatEvent, StoreError> {
    let state = goal.state.as_str();
    let scrubber = crate::chats::scrubber_of(secrets, chat);
    let clean = |text: &Option<String>| match &scrubber {
        Some(scrubber) => text.as_deref().map(|text| scrubber.text(text).into_owned()),
        None => text.clone(),
    };
    let (reason, remaining, last_report) = (
        clean(&goal.reason),
        clean(&goal.remaining),
        clean(&goal.last_report),
    );
    sqlx::query!(
        "UPDATE chat_goals SET state = ?2, reason = ?3, turns_used = ?4, turn_id = ?5,
                               remaining = ?6, last_report = ?7, stalls = ?8
         WHERE chat_id = ?1",
        chat,
        state,
        reason,
        goal.turns_used,
        goal.turn_id,
        remaining,
        last_report,
        goal.stalls,
    )
    .execute(&mut *conn)
    .await?;
    changed_in(secrets, conn, chat, Some(&goal.goal())).await
}

/// Record that `turn` is goal turn `step`: its prompt is not one the user typed.
async fn mark_goal_turn_in(
    conn: &mut SqliteConnection,
    turn: &mut ChatTurn,
    step: u32,
) -> Result<(), StoreError> {
    mark_app_sent_in(conn, turn).await?;
    let id = turn.id.to_string();
    sqlx::query!(
        "UPDATE chat_turns SET goal_step = ?2 WHERE id = ?1",
        id,
        step
    )
    .execute(conn)
    .await?;
    turn.goal_step = Some(step);
    Ok(())
}

/// Make `turn`, just appended, the first turn of a new goal of its chat, replacing any it has.
pub(crate) async fn set_goal_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    turn: &mut ChatTurn,
    limit: u32,
) -> Result<Vec<ChatEvent>, StoreError> {
    let chat = turn.chat_id.to_string();
    let mut events = remove_waiting_goal_turns_in(secrets, conn, &chat, Some(turn.id)).await?;
    mark_goal_turn_in(conn, turn, 1).await?;
    let id = turn.id.to_string();
    sqlx::query!(
        "INSERT OR REPLACE INTO chat_goals
             (chat_id, criteria, state, turns_used, turn_limit, turn_id)
         VALUES (?1, ?2, 'active', 1, ?3, ?4)",
        chat,
        turn.prompt,
        limit,
        id,
    )
    .execute(&mut *conn)
    .await?;
    let goal = load_in(conn, &chat).await?.map(|row| row.goal());
    events.push(changed_in(secrets, conn, &chat, goal.as_ref()).await?);
    Ok(events)
}

/// Take the goal turns still waiting in `chat`'s queue off it, `keep` aside.
async fn remove_waiting_goal_turns_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    chat: &str,
    keep: Option<ChatTurnId>,
) -> Result<Vec<ChatEvent>, StoreError> {
    let keep = keep.map(|id| id.to_string()).unwrap_or_default();
    let ids = sqlx::query_scalar!(
        r#"SELECT id AS "id!" FROM chat_turns
           WHERE chat_id = ?1 AND id <> ?2 AND goal_step IS NOT NULL AND status = 'QUEUED'
             AND job_id IS NULL AND steer_into IS NULL"#,
        chat,
        keep,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut events = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(turn) = get_turn_in(conn, &id).await? {
            sqlx::query!("DELETE FROM chat_turns WHERE id = ?1", id)
                .execute(&mut *conn)
                .await?;
            events.push(turn_event_in(secrets, conn, KIND_TURN_REMOVED, &turn).await?);
        }
    }
    Ok(events)
}

/// Whether a turn of `chat` is waiting or running.
async fn has_open_turn_in(conn: &mut SqliteConnection, chat: &str) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                          WHERE chat_id = ?1 AND status IN ('QUEUED', 'RUNNING')
                            AND rewound_by IS NULL) AS "open!: bool""#,
        chat,
    )
    .fetch_one(conn)
    .await?)
}

/// Append the goal's next turn with its job, on the thread's current model, access and targets.
/// A thread that is archived or deleted stops the goal instead. `goal` is updated, not saved.
async fn next_turn_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    chat: &str,
    goal: &mut GoalRow,
    subject: Option<ot_api::domain::ChatSubject>,
) -> Result<Option<ChatEvent>, StoreError> {
    let thread = get_chat_in(conn, chat)
        .await?
        .ok_or(StoreError::NotFound("chat"))?;
    if thread.archived_at.is_some() || thread.deleted_at.is_some() {
        goal.stop("the thread was archived or deleted");
        return Ok(None);
    }
    // A goal turn that never ran (its queue entry was removed) does not count.
    let step = goal.turns_used + 1;
    let prompt = if goal.turns_used == 0 {
        goal.criteria.clone()
    } else {
        goal_continuation(&goal.criteria, goal.remaining.as_deref())
    };
    let new = NewChatTurn {
        chat_id: thread.id,
        prompt,
        model: thread.model,
        effort: thread.effort,
        access: thread.access,
        targets: thread.targets,
        enqueue: true,
        subject,
        attachments: Vec::new(),
    };
    let mut turn = append_turn_in(secrets, conn, &new, true, None).await?;
    mark_goal_turn_in(conn, &mut turn, step).await?;
    goal.turns_used = step;
    goal.turn_id = turn.id.to_string();
    Ok(Some(
        turn_event_in(secrets, conn, KIND_TURN_ADDED, &turn).await?,
    ))
}

/// What a settled turn does to its chat's goal, on the transaction that settles it. Returns the
/// events to publish once it commits, and whether a job was written.
pub(crate) async fn goal_after_settle_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    turn: &ChatTurn,
    status: TurnStatus,
    outcome: Option<&str>,
    report: Option<TurnReport<'_>>,
) -> Result<(Vec<ChatEvent>, bool), StoreError> {
    let chat = turn.chat_id.to_string();
    let Some(mut goal) = load_in(conn, &chat).await? else {
        return Ok((Vec::new(), false));
    };
    let id = turn.id.to_string();
    if status != TurnStatus::Completed {
        if goal.state != GoalState::Active {
            return Ok((Vec::new(), false));
        }
        // Send now stops the running turn for a message of the user's: the goal waits for it.
        if status == TurnStatus::Cancelled {
            let replaced = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                                  WHERE chat_id = ?1 AND id <> ?2 AND status = 'QUEUED'
                                    AND job_id IS NOT NULL) AS "next!: bool""#,
                chat,
                id,
            )
            .fetch_one(&mut *conn)
            .await?;
            if replaced {
                return Ok((Vec::new(), false));
            }
        }
        goal.stop(match status {
            TurnStatus::Cancelled => "you stopped it".to_owned(),
            _ => format!(
                "a turn failed: {}",
                outcome.unwrap_or("it ended without a result")
            ),
        });
        return Ok((vec![save_in(secrets, conn, &chat, &goal).await?], false));
    }
    let mut events = Vec::new();
    let mut touched = false;
    if goal.turn_id == id
        && goal.state != GoalState::Met
        && let Some(report) = report
    {
        touched = true;
        match goal_verdict(report.reply) {
            GoalVerdict::Met => {
                goal.state = GoalState::Met;
                goal.reason = None;
                goal.remaining = None;
            }
            GoalVerdict::NotMet(left) => {
                // What the turn says is left, or the whole reply when it says nothing.
                let said = left.as_deref().unwrap_or(report.reply);
                let said = said
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase();
                let stalled = !report.changed && goal.last_report.as_deref() == Some(&said);
                goal.stalls = if stalled { goal.stalls + 1 } else { 0 };
                goal.last_report = Some(said);
                goal.remaining = left;
                if goal.state == GoalState::Active {
                    if goal.stalls >= GOAL_STALL_TURNS {
                        goal.stop("two turns in a row made no progress");
                    } else if goal.turns_used >= goal.turn_limit {
                        goal.stop(format!("it reached its limit of {} turns", goal.turn_limit));
                    }
                }
            }
        }
    }
    let mut appended = false;
    if goal.state == GoalState::Active
        && goal.turns_used < goal.turn_limit
        && !has_open_turn_in(conn, &chat).await?
    {
        touched = true;
        if let Some(event) = next_turn_in(secrets, conn, &chat, &mut goal, turn.subject).await? {
            events.push(event);
            appended = true;
        }
    }
    if touched {
        events.push(save_in(secrets, conn, &chat, &goal).await?);
    }
    Ok((events, appended))
}

/// The goal turn `turn` was taken off the queue before it ran: the goal pauses.
pub(crate) async fn goal_after_removal_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    turn: &ChatTurn,
) -> Result<Option<ChatEvent>, StoreError> {
    let chat = turn.chat_id.to_string();
    let Some(mut goal) = load_in(conn, &chat).await? else {
        return Ok(None);
    };
    if goal.turn_id != turn.id.to_string() || goal.state != GoalState::Active {
        return Ok(None);
    }
    goal.state = GoalState::Paused;
    goal.turns_used = goal.turns_used.saturating_sub(1);
    Ok(Some(save_in(secrets, conn, &chat, &goal).await?))
}

impl Store {
    /// The chat's goal, when it has one.
    pub async fn chat_goal(&self, chat_id: ChatId) -> Result<Option<ChatGoal>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        Ok(load_in(&mut conn, &chat_id.to_string())
            .await?
            .map(|row| row.goal()))
    }

    /// The running goal turn `turn_id` waits on the user: an active goal stops, saying `why`.
    pub async fn stop_waiting_goal(
        &self,
        turn_id: ChatTurnId,
        why: &str,
    ) -> Result<(), StoreError> {
        let id = turn_id.to_string();
        let mut tx = self.begin().await?;
        let Some(turn) = get_turn_in(&mut tx, &id).await? else {
            return Ok(());
        };
        let chat = turn.chat_id.to_string();
        let Some(mut goal) = load_in(&mut tx, &chat).await? else {
            return Ok(());
        };
        if goal.turn_id != id || goal.state != GoalState::Active {
            return Ok(());
        }
        goal.stop(why);
        let event = save_in(&self.secrets, &mut tx, &chat, &goal).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        Ok(())
    }

    /// `/goal pause`, `resume` and `clear`. Returns the goal as it now is.
    pub async fn control_goal(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> Result<Option<ChatGoal>, StoreError> {
        let chat = chat_id.to_string();
        let mut tx = self.begin().await?;
        let mut goal = load_in(&mut tx, &chat)
            .await?
            .ok_or(StoreError::NotFound("goal"))?;
        let mut events = Vec::new();
        let mut appended = false;
        let now = match action {
            GoalAction::Clear => {
                events = remove_waiting_goal_turns_in(&self.secrets, &mut tx, &chat, None).await?;
                sqlx::query!("DELETE FROM chat_goals WHERE chat_id = ?1", chat)
                    .execute(&mut *tx)
                    .await?;
                events.push(changed_in(&self.secrets, &mut tx, &chat, None).await?);
                None
            }
            GoalAction::Pause => {
                if goal.state == GoalState::Active {
                    goal.state = GoalState::Paused;
                    events.push(save_in(&self.secrets, &mut tx, &chat, &goal).await?);
                }
                Some(goal.goal())
            }
            GoalAction::Resume => {
                if goal.state == GoalState::Met {
                    return Err(StoreError::Invalid("the goal is already met".to_owned()));
                }
                if goal.turns_used >= goal.turn_limit {
                    return Err(StoreError::Invalid(format!(
                        "the goal used all {} of its turns: set it again with a higher --turns",
                        goal.turn_limit
                    )));
                }
                crate::chats::refuse_archived_in(&mut tx, &chat).await?;
                goal.state = GoalState::Active;
                goal.reason = None;
                goal.stalls = 0;
                // A turn in flight carries the goal on when it ends. Otherwise the queue's next
                // message goes first, and with no queue the next goal turn does.
                let running = crate::chats::chat_running_in(&mut tx, &chat).await?;
                if !running {
                    let waiting = sqlx::query_scalar!(
                        r#"SELECT id AS "id!" FROM chat_turns
                           WHERE chat_id = ?1 AND status = 'QUEUED' AND job_id IS NULL
                             AND rewound_by IS NULL
                           ORDER BY seq LIMIT 1"#,
                        chat,
                    )
                    .fetch_optional(&mut *tx)
                    .await?;
                    match waiting {
                        Some(id) => {
                            events.push(
                                crate::chats::enqueue_turn_in(&self.secrets, &mut tx, &id).await?,
                            );
                            appended = true;
                        }
                        None => {
                            if let Some(event) =
                                next_turn_in(&self.secrets, &mut tx, &chat, &mut goal, None).await?
                            {
                                events.push(event);
                                appended = true;
                            }
                        }
                    }
                }
                events.push(save_in(&self.secrets, &mut tx, &chat, &goal).await?);
                Some(goal.goal())
            }
        };
        tx.commit().await?;
        if appended {
            self.wake_jobs();
        }
        for event in events {
            self.chat_hub.publish_event(event);
        }
        self.publish_turn_changed(chat_id).await;
        Ok(now)
    }
}
