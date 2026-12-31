//! `composer.suggest` (plan 01a29437): the message the user is likely to send next, asked for by
//! a window showing a turn that has just completed. Several windows asking about one turn share
//! one model call.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ot_api::domain::{ChatTurn, ChatTurnId, ChatTurnKind, GoalState, TurnStatus};
use ot_api::{ApiError, RpcResult};
use ot_textgen::{TextContext, TextKind};
use tokio::sync::OnceCell;

use crate::Service;
use crate::rpc::store_error;

/// How many turns' answers are kept.
const KEPT: usize = 32;
/// The most characters of a reply sent to the model: its end, where the next step is.
const REPLY_TAIL: usize = 6_000;

type Answer = Arc<OnceCell<Option<String>>>;

/// The latest turns asked about, with what was answered.
#[derive(Debug, Default)]
pub(crate) struct Suggestions(Mutex<VecDeque<(ChatTurnId, Answer)>>);

impl Suggestions {
    fn answer(&self, turn: ChatTurnId) -> Answer {
        let mut kept = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, answer)) = kept.iter().find(|(id, _)| *id == turn) {
            return Arc::clone(answer);
        }
        if kept.len() == KEPT {
            kept.pop_front();
        }
        let answer = Answer::default();
        kept.push_back((turn, Arc::clone(&answer)));
        answer
    }
}

impl Service {
    pub(crate) async fn composer_suggest_now(
        &self,
        turn_id: ChatTurnId,
    ) -> RpcResult<Option<String>> {
        if self.caller.is_agent() {
            return Err(ApiError::Forbidden(
                "an agent cannot ask for a suggested message".to_owned(),
            )
            .into());
        }
        let Some(turn) = self.suggestible(turn_id).await? else {
            return Ok(None);
        };
        let answer = self.suggestions.answer(turn_id);
        let suggestion = answer
            .get_or_init(|| self.write_suggestion(&turn))
            .await
            .clone();
        // The thread may have moved on while the model was writing.
        Ok(match self.suggestible(turn_id).await? {
            Some(_) => suggestion,
            None => None,
        })
    }

    /// Turn `id`, when a next message may be suggested after it.
    async fn suggestible(&self, id: ChatTurnId) -> RpcResult<Option<ChatTurn>> {
        let Some(turn) = self.store.get_chat_turn(id).await.map_err(store_error)? else {
            return Ok(None);
        };
        if turn.status != TurnStatus::Completed || turn.kind != ChatTurnKind::Prompt {
            return Ok(None);
        }
        let chat = self.require_chat(turn.chat_id).await?;
        if chat.automation_id.is_some()
            || chat.parent_chat_id.is_some()
            || chat.native_subagent
            || chat.deleted_at.is_some()
        {
            return Ok(None);
        }
        let goal = self.store.chat_goal(chat.id).await.map_err(store_error)?;
        if goal.is_some_and(|goal| goal.state == GoalState::Active) {
            return Ok(None);
        }
        let turns = self
            .store
            .list_chat_turns(chat.id)
            .await
            .map_err(store_error)?;
        // A first prompt the app did not take from the user is an agent's thread. A goal's turns
        // are marked the same way, and are the user's.
        let by_an_agent = turns
            .first()
            .is_some_and(|first| first.app_sent && first.goal_step.is_none());
        // A queued turn comes after this one, so being last also means nothing waits.
        let latest = turns.last().is_some_and(|last| last.id == id);
        Ok((latest && !by_an_agent).then_some(turn))
    }

    async fn write_suggestion(&self, turn: &ChatTurn) -> Option<String> {
        self.saved_generator().await.ok()?;
        let reply = match self.store.chat_transcript(turn.chat_id).await {
            Ok(mut turns) => turns.pop()?.reply,
            Err(err) => {
                tracing::warn!(%err, chat = %turn.chat_id, "could not read the last reply");
                return None;
            }
        };
        let skip = reply.chars().count().saturating_sub(REPLY_TAIL);
        let tail: String = reply.chars().skip(skip).collect();
        let context = TextContext::new(format!("The user's last message:\n{}", turn.prompt))
            .with_details(format!("The agent replied:\n{tail}"));
        self.textgen()
            .generate(TextKind::NextPrompt, &context)
            .await
    }
}
