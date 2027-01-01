//! Waiting on a chat from outside the apps (plan 01a23a7f): until a turn settles, needs the user,
//! or a timeout passes. `ot-mcp`'s `wait_for_chat` and `ot thread wait` share it.

use std::time::{Duration, Instant};

use ot_api::domain::{
    ChatAgentEvent, ChatAttention, ChatId, ChatTurn, ChatTurnId, RESTART_RESUME_PROMPT, TurnStatus,
};
use ot_api::{CHAT_TURNS_MAX, ChatTurnEvents, InputKind, OtApiClient};

use crate::{Client, ClientError};

/// How a wait ended.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatWait {
    /// The turn ended (completed, failed, cancelled or interrupted): see its `status`.
    Settled {
        turn: ChatTurn,
        /// The agent's reply text, its `text` events joined.
        reply: String,
    },
    /// A running turn of the chat waits on a tool approval or an answer. It may not be the turn
    /// waited on: one queued behind a waiting turn cannot run until that one is answered.
    AwaitingInput { turn: ChatTurn, input: PendingInput },
    /// Neither happened before the timeout; the turn is as it was last seen.
    TimedOut { turn: ChatTurn },
}

/// The request a turn paused on.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingInput {
    pub kind: InputKind,
    pub request_id: String,
    /// The `permissionRequested` or `questionAsked` event itself: the tool and its input, or
    /// the questions and their options.
    pub event: ChatAgentEvent,
}

/// Why a wait could not start or go on.
#[derive(Debug, thiserror::Error)]
pub enum WaitError {
    #[error(transparent)]
    Call(#[from] ClientError),
    #[error("chat not found: {0}")]
    NoChat(ChatId),
    #[error("the chat has no turns yet: send it a message first")]
    NoTurns,
    #[error("turn {0} is not among the chat's latest {CHAT_TURNS_MAX} turns")]
    NoTurn(ChatTurnId),
}

/// Wait on `turn` of `chat`, or on its newest turn when `turn` is `None` (chosen once, at the
/// start, so a message sent during the wait does not move the target). Looks every `poll` until
/// the turn settles, a running turn of the chat needs input, or `timeout` passes. A zero timeout
/// looks once. A turn that a restart of `otd` cut off, and that `otd` continues in a new one, goes
/// on in that one.
pub async fn wait_for_chat(
    client: &Client,
    chat: ChatId,
    turn: Option<ChatTurnId>,
    timeout: Duration,
    poll: Duration,
) -> Result<ChatWait, WaitError> {
    let deadline = Instant::now() + timeout;
    let mut target = turn;
    // `otd` settles a cut-off turn just before it sends the one that continues it.
    let mut looked_again = false;
    loop {
        let item = client
            .chat_get(chat)
            .await?
            .ok_or(WaitError::NoChat(chat))?;
        let page = client.chat_turns(chat, None, Some(CHAT_TURNS_MAX)).await?;
        let wanted = match target {
            Some(id) => id,
            None => {
                let newest = page.turns.last().ok_or(WaitError::NoTurns)?.turn.id;
                target = Some(newest);
                newest
            }
        };
        let found = page
            .turns
            .iter()
            .find(|t| t.turn.id == wanted)
            .ok_or(WaitError::NoTurn(wanted))?;
        if found.turn.status == TurnStatus::Interrupted {
            if let Some(next) = continuation(&page.turns, &found.turn) {
                target = Some(next);
                continue;
            }
            if !looked_again && Instant::now() < deadline {
                looked_again = true;
                tokio::time::sleep(poll.min(deadline.saturating_duration_since(Instant::now())))
                    .await;
                continue;
            }
        }
        if found.turn.status.is_settled() {
            return Ok(ChatWait::Settled {
                turn: found.turn.clone(),
                reply: reply_text(found),
            });
        }
        if matches!(
            item.attention,
            ChatAttention::NeedsApproval | ChatAttention::NeedsInput
        ) && let Some((waiting, input)) = page
            .turns
            .iter()
            .rev()
            .filter(|t| !t.turn.status.is_settled())
            .find_map(|t| pending_input(t).map(|input| (t, input)))
        {
            return Ok(ChatWait::AwaitingInput {
                turn: waiting.turn.clone(),
                input,
            });
        }
        if Instant::now() >= deadline {
            return Ok(ChatWait::TimedOut {
                turn: found.turn.clone(),
            });
        }
        tokio::time::sleep(poll.min(deadline.saturating_duration_since(Instant::now()))).await;
    }
}

/// The turn `otd` sent to go on with `cut`, which its restart interrupted: the first later one it
/// sent with the restart's prompt, or with the same prompt again when the agent had no session yet.
fn continuation(turns: &[ChatTurnEvents], cut: &ChatTurn) -> Option<ChatTurnId> {
    turns
        .iter()
        .map(|t| &t.turn)
        .filter(|turn| turn.seq > cut.seq && turn.app_sent)
        .find(|turn| turn.prompt == RESTART_RESUME_PROMPT || turn.prompt == cut.prompt)
        .map(|turn| turn.id)
}

/// A turn's reply: its last `text` event. The text events before it are the agent narrating
/// between tool calls; the loop likewise reads only a turn's final result.
#[must_use]
pub fn reply_text(turn: &ChatTurnEvents) -> String {
    turn.events
        .iter()
        .rev()
        .filter(|event| event.kind == "text")
        .find_map(|event| event.payload.get("text").and_then(|t| t.as_str()))
        .unwrap_or_default()
        .to_owned()
}

/// The newest request of `turn` that nothing has answered yet.
#[must_use]
pub fn pending_input(turn: &ChatTurnEvents) -> Option<PendingInput> {
    let mut open: Vec<PendingInput> = Vec::new();
    for event in &turn.events {
        let Ok(parsed) = serde_json::from_value::<ChatAgentEvent>(event.payload.clone()) else {
            continue;
        };
        match &parsed {
            ChatAgentEvent::PermissionRequested { request_id, .. } => open.push(PendingInput {
                kind: InputKind::Approval,
                request_id: request_id.clone(),
                event: parsed.clone(),
            }),
            ChatAgentEvent::QuestionAsked { request_id, .. } => open.push(PendingInput {
                kind: InputKind::Question,
                request_id: request_id.clone(),
                event: parsed.clone(),
            }),
            ChatAgentEvent::SecretRequested { request_id, .. } => open.push(PendingInput {
                kind: InputKind::Secret,
                request_id: request_id.clone(),
                event: parsed.clone(),
            }),
            ChatAgentEvent::PermissionResolved { request_id, .. }
            | ChatAgentEvent::SecretResolved { request_id, .. }
            | ChatAgentEvent::QuestionAnswered { request_id, .. } => {
                open.retain(|input| &input.request_id != request_id);
            }
            _ => {}
        }
    }
    open.pop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_api::domain::{
        ChatAccess, ChatEvent, PermissionAnswer, PermissionResolvedBy, UnixMillis,
    };
    use serde_json::json;

    fn turn(events: Vec<serde_json::Value>) -> ChatTurnEvents {
        let chat_id = ChatId::new_v7();
        let turn: ChatTurn = serde_json::from_value(json!({
            "id": ChatTurnId::new_v7(),
            "chatId": chat_id,
            "seq": 1,
            "prompt": "go",
            "access": ChatAccess::Supervised,
            "targets": [],
            "status": TurnStatus::Running,
            "createdAt": 0,
        }))
        .unwrap_or_else(|err| panic!("{err}"));
        let events = events
            .into_iter()
            .enumerate()
            .map(|(n, payload)| ChatEvent {
                id: i64::try_from(n).unwrap_or_default(),
                chat_id,
                turn_id: Some(turn.id),
                kind: payload["kind"].as_str().unwrap_or_default().to_owned(),
                payload,
                at: UnixMillis(0),
            })
            .collect();
        ChatTurnEvents { turn, events }
    }

    fn json_of(event: &ChatAgentEvent) -> serde_json::Value {
        serde_json::to_value(event).unwrap_or_else(|err| panic!("{err}"))
    }

    #[test]
    fn the_newest_unanswered_request_is_pending() {
        let asked = |id: &str| ChatAgentEvent::PermissionRequested {
            request_id: id.to_owned(),
            tool: "Bash".to_owned(),
            input: json!({}),
            description: None,
            blocked_path: None,
        };
        let resolved = ChatAgentEvent::PermissionResolved {
            request_id: "a".to_owned(),
            decision: PermissionAnswer::Allow,
            by: PermissionResolvedBy::User,
        };
        let question = ChatAgentEvent::QuestionAsked {
            request_id: "q".to_owned(),
            questions: Vec::new(),
        };
        let done = turn(vec![json_of(&asked("a")), json_of(&resolved)]);
        assert_eq!(pending_input(&done), None);

        let waiting = turn(vec![
            json_of(&asked("a")),
            json_of(&resolved),
            json!({"kind": "text", "text": "hi"}),
            json_of(&question),
        ]);
        let pending = pending_input(&waiting);
        assert_eq!(pending.as_ref().map(|p| p.kind), Some(InputKind::Question));
        assert_eq!(pending.map(|p| p.request_id), Some("q".to_owned()));
        assert_eq!(reply_text(&waiting), "hi");

        let wants = json!({
            "kind": "secretRequested", "requestId": "s", "name": "KEY", "reason": "to test",
            "destination": {"kind": "file"},
        });
        let pending = pending_input(&turn(vec![wants.clone()]));
        assert_eq!(pending.map(|p| p.kind), Some(InputKind::Secret));
        let given = json!({
            "kind": "secretResolved", "requestId": "s", "outcome": {"status": "canceled"},
            "by": "cancel",
        });
        assert_eq!(pending_input(&turn(vec![wants, given])), None);
    }

    #[test]
    fn the_reply_is_the_last_text_of_the_turn_not_its_narration() {
        let narrated = turn(vec![
            json!({"kind": "text", "text": "Let me look at the code."}),
            json!({"kind": "toolCall", "name": "Read"}),
            json!({"kind": "text", "text": "Now the tests."}),
            json!({"kind": "toolCall", "name": "Bash"}),
            json!({"kind": "text", "text": "Done: fixed it."}),
        ]);
        assert_eq!(reply_text(&narrated), "Done: fixed it.");
        assert_eq!(reply_text(&turn(Vec::new())), "");
    }

    #[test]
    fn a_cut_off_turn_goes_on_in_the_one_otd_sent_for_it() {
        let numbered = |seq: i64, prompt: &str, app_sent: bool| {
            let mut made = turn(Vec::new());
            made.turn.seq = seq;
            made.turn.prompt = prompt.to_owned();
            made.turn.app_sent = app_sent;
            made
        };
        let cut = numbered(2, "go", false);
        let earlier = numbered(1, "go", true);
        let queued = numbered(3, "and then", false);
        let same_words = numbered(4, "go", false);
        let resumed = numbered(5, RESTART_RESUME_PROMPT, true);
        let sent_again = numbered(5, "go", true);
        let mut turns = vec![earlier, cut.clone(), queued, same_words];
        assert_eq!(continuation(&turns, &cut.turn), None);
        turns.push(resumed.clone());
        assert_eq!(continuation(&turns, &cut.turn), Some(resumed.turn.id));
        turns.pop();
        turns.push(sent_again.clone());
        assert_eq!(continuation(&turns, &cut.turn), Some(sent_again.turn.id));
    }
}
