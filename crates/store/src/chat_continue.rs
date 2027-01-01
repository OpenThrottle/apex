//! Continue on another machine (OT plan 01a2a1cb, R13): a thread's settled turns exported as a
//! pack's history, a thread made from one, and the marker on each end of a move.

use ot_api::domain::{
    AgentSessionEnd, Chat, ChatAccess, ChatId, ChatTurnId, CheckoutId, UnixMillis,
};
use ot_api::{ChatContinuation, ChatHistory, ContinuationDirection, PackEvent, PackTurn};

use crate::chat_secrets::SecretPaths;
use crate::chats::get_chat_in;
use crate::{Store, StoreError};

/// What a thread made from a pack starts with.
#[derive(Clone, Debug)]
pub struct NewContinuedChat {
    pub title: String,
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: ChatAccess,
    /// The checkouts it works in on this machine, in order.
    pub targets: Vec<CheckoutId>,
    /// The linked machine it came from, by its name here.
    pub machine: String,
    /// That machine's display name.
    pub environment: String,
    pub source_chat_id: ChatId,
}

fn continuation_of(
    chat_id: &str,
    direction: &str,
    machine: String,
    environment: String,
    other: &str,
    at: i64,
) -> Result<ChatContinuation, StoreError> {
    Ok(ChatContinuation {
        chat_id: chat_id.parse().map_err(StoreError::corrupt)?,
        direction: match direction {
            "from" => ContinuationDirection::From,
            "to" => ContinuationDirection::To,
            other => {
                return Err(StoreError::corrupt(format!(
                    "continuation direction {other}"
                )));
            }
        },
        machine,
        environment,
        other_chat_id: other.parse().map_err(StoreError::corrupt)?,
        at: UnixMillis(at),
    })
}

impl Store {
    /// Where the thread was moved to, or came from.
    pub async fn chat_continuation(
        &self,
        chat_id: ChatId,
    ) -> Result<Option<ChatContinuation>, StoreError> {
        let id = chat_id.to_string();
        let row = sqlx::query!(
            r#"SELECT direction AS "direction!", machine AS "machine!",
                      environment AS "environment!", other_chat_id AS "other!", at AS "at!"
               FROM chat_continuations WHERE chat_id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            continuation_of(
                &id,
                &row.direction,
                row.machine,
                row.environment,
                &row.other,
                row.at,
            )
        })
        .transpose()
    }

    /// Mark the thread as continued on another environment: from now on it is read-only. Refused
    /// (`Invalid`) when it was already moved or came from a move, or when a turn is running or
    /// queued, checked in the same transaction as the write so a send cannot slip in between.
    pub async fn mark_chat_continued(
        &self,
        chat_id: ChatId,
        machine: &str,
        environment: &str,
        new_chat_id: ChatId,
    ) -> Result<ChatContinuation, StoreError> {
        let id = chat_id.to_string();
        let other = new_chat_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        get_chat_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        let open = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                              WHERE chat_id = ?1 AND status IN ('QUEUED', 'RUNNING'))
                   AS "open!: bool""#,
            id,
        )
        .fetch_one(&mut *tx)
        .await?;
        if open {
            return Err(StoreError::Invalid(
                "a turn started in the thread while it was being moved".to_owned(),
            ));
        }
        let inserted = sqlx::query!(
            "INSERT INTO chat_continuations (chat_id, direction, machine, environment,
                                             other_chat_id, at)
             VALUES (?1, 'to', ?2, ?3, ?4, ?5)
             ON CONFLICT (chat_id) DO NOTHING",
            id,
            machine,
            environment,
            other,
            now,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            return Err(StoreError::Invalid(
                "the thread was already moved, or came from another machine".to_owned(),
            ));
        }
        tx.commit().await?;
        self.publish_chat_changed(chat_id).await;
        Ok(ChatContinuation {
            chat_id,
            direction: ContinuationDirection::To,
            machine: machine.to_owned(),
            environment: environment.to_owned(),
            other_chat_id: new_chat_id,
            at: UnixMillis(now),
        })
    }

    /// The thread's settled turns (not queued, not running, not hidden by Edit from here) and
    /// their events, as a pack carries them: without the places of its secret files.
    pub async fn export_chat_history(&self, chat_id: ChatId) -> Result<ChatHistory, StoreError> {
        let id = chat_id.to_string();
        let turns = sqlx::query!(
            r#"SELECT id AS "id!", seq AS "seq!", prompt AS "prompt!", model, effort,
                      access AS "access!", status AS "status!", outcome, cost_usd,
                      created_at AS "created_at!", started_at, finished_at,
                      cancel_requested_at, kind, app_sent AS "app_sent!: bool"
               FROM chat_turns
               WHERE chat_id = ?1 AND status NOT IN ('QUEUED', 'RUNNING') AND rewound_by IS NULL
               ORDER BY seq"#,
            id,
        )
        .fetch_all(&self.pool)
        .await?;
        let events = sqlx::query!(
            r#"SELECT turn_id, kind AS "kind!", payload AS "payload!", at AS "at!"
               FROM chat_events
               WHERE chat_id = ?1 AND turn_id IS NOT NULL
               ORDER BY id"#,
            id,
        )
        .fetch_all(&self.pool)
        .await?;
        let secret_paths = SecretPaths::of(&mut *self.pool.acquire().await?, &id).await?;
        let mut history = ChatHistory::default();
        for event in events {
            let Some(turn) = turns
                .iter()
                .find(|turn| Some(turn.id.as_str()) == event.turn_id.as_deref())
            else {
                continue;
            };
            let mut payload = serde_json::from_str(&event.payload).map_err(StoreError::corrupt)?;
            secret_paths.hide_in(&mut payload);
            history.events.push(PackEvent {
                turn_seq: turn.seq,
                kind: event.kind,
                payload,
                at: event.at,
            });
        }
        for mut turn in turns {
            secret_paths.hide(&mut turn.prompt);
            if let Some(outcome) = &mut turn.outcome {
                secret_paths.hide(outcome);
            }
            history.turns.push(PackTurn {
                seq: turn.seq,
                prompt: turn.prompt,
                model: turn.model,
                effort: turn.effort,
                access: turn.access,
                status: turn.status,
                outcome: turn.outcome,
                cost_usd: turn.cost_usd,
                created_at: turn.created_at,
                started_at: turn.started_at,
                finished_at: turn.finished_at,
                cancel_requested_at: turn.cancel_requested_at,
                kind: turn.kind,
                app_sent: turn.app_sent,
            });
        }
        Ok(history)
    }

    /// Make a thread from a pack's history: the turns and events under new ids in the same
    /// order, two agent sessions as a fork through the handoff makes (so the next turn starts a
    /// new session seeded from the history), and the `from` marker. All or nothing.
    pub async fn import_continued_chat(
        &self,
        new: NewContinuedChat,
        history: &ChatHistory,
    ) -> Result<Chat, StoreError> {
        let new_id = ChatId::new_v7();
        let key = new_id.to_string();
        let now = UnixMillis::now().0;
        let access = new.access.as_str();
        let targets = serde_json::to_string(&new.targets).map_err(StoreError::corrupt)?;
        let target_ids: Vec<String> = new.targets.iter().map(ToString::to_string).collect();
        let source = new.source_chat_id.to_string();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO chats (id, title, title_set_by_user, driver, model, effort, access,
                                targets, created_at, updated_at)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            key,
            new.title,
            new.driver,
            new.model,
            new.effort,
            access,
            targets,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let mut turn_ids: Vec<(i64, String)> = Vec::new();
        for turn in &history.turns {
            let turn_id = ChatTurnId::new_v7().to_string();
            sqlx::query!(
                "INSERT INTO chat_turns (id, chat_id, seq, prompt, model, effort, access, targets,
                                         status, outcome, cost_usd, created_at, started_at,
                                         finished_at, cancel_requested_at, kind, app_sent)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17)",
                turn_id,
                key,
                turn.seq,
                turn.prompt,
                turn.model,
                turn.effort,
                turn.access,
                targets,
                turn.status,
                turn.outcome,
                turn.cost_usd,
                turn.created_at,
                turn.started_at,
                turn.finished_at,
                turn.cancel_requested_at,
                turn.kind,
                turn.app_sent,
            )
            .execute(&mut *tx)
            .await?;
            turn_ids.push((turn.seq, turn_id));
        }
        for event in &history.events {
            let Some((_, turn_id)) = turn_ids.iter().find(|(seq, _)| *seq == event.turn_seq) else {
                continue;
            };
            let mut payload = event.payload.clone();
            if let Some(turn) = payload
                .get_mut("turn")
                .and_then(|turn| turn.as_object_mut())
            {
                turn.insert("id".to_owned(), turn_id.clone().into());
                turn.insert("chatId".to_owned(), key.clone().into());
                if turn.contains_key("jobId") {
                    turn.insert("jobId".to_owned(), serde_json::Value::Null);
                }
                if turn.contains_key("targets") {
                    turn.insert("targets".to_owned(), target_ids.clone().into());
                }
            }
            if let Some(slot) = payload.get_mut("turnId") {
                *slot = turn_id.clone().into();
            }
            let payload = payload.to_string();
            sqlx::query!(
                "INSERT INTO chat_events (chat_id, turn_id, kind, payload, at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                key,
                turn_id,
                event.kind,
                payload,
                event.at,
            )
            .execute(&mut *tx)
            .await?;
        }
        let last_seq = history.turns.iter().map(|turn| turn.seq).max().unwrap_or(0);
        let reason = AgentSessionEnd::ForkedWithHistory.as_str();
        sqlx::query!(
            "INSERT INTO chat_sessions (chat_id, seq, after_turn_seq, started_at, ended_at,
                                        end_reason, driver)
             VALUES (?1, 1, 0, ?2, ?2, ?3, ?4)",
            key,
            now,
            reason,
            new.driver,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO chat_sessions (chat_id, seq, after_turn_seq, started_at, driver)
             VALUES (?1, 2, ?2, ?3, ?4)",
            key,
            last_seq,
            now,
            new.driver,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO chat_continuations (chat_id, direction, machine, environment,
                                             other_chat_id, at)
             VALUES (?1, 'from', ?2, ?3, ?4, ?5)",
            key,
            new.machine,
            new.environment,
            source,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }
}
