//! A finished turn's reply as text, for Add to chat (plan 01a29ab9, [`crate::add_to_chat`]): the
//! last stretch of text the agent wrote, as the Markdown it sent.

use ot_client::domain::{AgentSessionEnd, ChatTurnId};

use super::visibility::reply_start;
use super::{ConversationScreen, Item, TurnState};

impl TurnState {
    /// The final reply's Markdown once the turn has ended; `None` while it runs or when it wrote
    /// nothing.
    fn finished_reply(&self) -> Option<String> {
        if !self.turn.status.is_settled() {
            return None;
        }
        let parts: Vec<&str> = self.items[reply_start(&self.items)..]
            .iter()
            .filter_map(|item| match item {
                Item::Text { source, .. } if !source.trim().is_empty() => Some(source.trim()),
                _ => None,
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

impl ConversationScreen {
    /// The reply of the finished turn `turn_id`.
    pub(crate) fn finished_reply(&self, turn_id: ChatTurnId) -> Option<String> {
        self.turns
            .iter()
            .find(|state| state.turn.id == turn_id)
            .and_then(TurnState::finished_reply)
    }

    /// The last turn a fork carried over from its parent: its turns up to there are the parent's,
    /// so there is nothing of this thread's in them to bring back.
    fn forked_at(&self) -> Option<i64> {
        self.agent_sessions
            .windows(2)
            .filter(|pair| {
                matches!(
                    pair[0].end_reason,
                    Some(AgentSessionEnd::Forked | AgentSessionEnd::ForkedWithHistory)
                )
            })
            .map(|pair| pair[1].after_turn_seq)
            .max()
    }

    /// The finished turns with a reply of this thread's own (not carried over by a fork), oldest
    /// first.
    pub(crate) fn replied_turns(&self) -> Vec<ChatTurnId> {
        let forked_at = self.forked_at().unwrap_or(i64::MIN);
        self.turns
            .iter()
            .filter(|state| state.turn.seq > forked_at && state.finished_reply().is_some())
            .map(|state| state.turn.id)
            .collect()
    }
}
