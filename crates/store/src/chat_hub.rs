//! The chat live channel (ADR-24): what `chat.subscribe` and `chat.subscribeList` stream.
//!
//! One `tokio::sync::broadcast` carries every [`ChatStreamItem`]: stored [`ChatEvent`]s (published
//! after their commit), text deltas (never stored), and changes to the sidebar. The hub also keeps
//! the running turn's deltas per chat, so a subscriber that joins mid-turn gets the text so far.
//! The broadcast only wakes subscribers; `chat_events` is the record, and a subscriber that lags
//! re-reads it.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ot_api::domain::{ChatEvent, ChatId, ChatListItem, ChatTurnId};
use tokio::sync::broadcast;

/// How many unread items one subscriber may fall behind by. Deltas are frequent, so this is far
/// above the task-status channel's.
const CHAT_BUFFER: usize = 8192;

/// The `chat_events.kind` of a complete assistant text block. It supersedes the deltas before it.
pub const KIND_TEXT: &str = "text";
/// A turn was added (`chat.send`): payload `{"turn": ChatTurn}`.
pub const KIND_TURN_ADDED: &str = "turnAdded";
/// A turn changed (edited, send-now, cancel requested, started, settled): payload
/// `{"turn": ChatTurn}`. The runner writes this when it starts and settles a turn.
pub const KIND_TURN_UPDATED: &str = "turnUpdated";
/// A queued turn was removed: payload `{"turnId": ChatTurnId}`.
pub const KIND_TURN_REMOVED: &str = "turnRemoved";
/// The chat's agent session ended and a new one began (`/clear`, `/compact`, a restart): payload
/// `{"ended": AgentSession, "started": AgentSession}`, chat-level (no turn).
pub const KIND_AGENT_SESSION_STARTED: &str = "agentSessionStarted";

/// One thing on the live channel.
// Short-lived values on a broadcast channel; boxing the sidebar row would touch every subscriber.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum ChatStreamItem {
    /// A row of `chat_events`, published after it committed.
    Event(ChatEvent),
    /// A piece of the running turn's text. Never stored.
    TextDelta {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        text: String,
    },
    /// A chat's sidebar row changed: created, renamed, pinned, deleted, restored, started or
    /// finished a turn (so the running flag and the order).
    ListChanged(ChatListItem),
}

/// What [`crate::Store::join_chat`] hands a new `chat.subscribe`.
#[derive(Debug)]
pub struct ChatJoin {
    /// Live items from the moment of joining; filter by chat.
    pub rx: broadcast::Receiver<ChatStreamItem>,
    /// The text of the running turn so far, if any deltas are buffered.
    pub buffered: Option<BufferedText>,
    /// The highest event id published so far. The buffered text is consistent with the events up
    /// to here: replay from the table only up to it, and the rest arrives on `rx`.
    pub published_up_to: i64,
}

/// A running turn's text so far, from deltas that no complete `text` event has superseded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferedText {
    pub turn_id: ChatTurnId,
    pub text: String,
}

#[derive(Debug, Default)]
struct HubState {
    buffers: HashMap<ChatId, BufferedText>,
    published_up_to: i64,
    /// Whether `published_up_to` has been taken from the table (events from before this run were
    /// never published, so the first join must start from what is stored).
    seeded: bool,
}

/// The broadcast plus the delta buffers. Both change under one lock, so a join sees a buffer and a
/// receiver that agree.
#[derive(Debug)]
pub(crate) struct ChatHub {
    tx: broadcast::Sender<ChatStreamItem>,
    state: Mutex<HubState>,
}

impl ChatHub {
    pub(crate) fn new() -> Self {
        Self {
            tx: broadcast::channel(CHAT_BUFFER).0,
            state: Mutex::new(HubState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn publish_event(&self, event: ChatEvent) {
        let mut state = self.lock();
        if event.kind == KIND_TEXT
            && state
                .buffers
                .get(&event.chat_id)
                .is_some_and(|buffer| Some(buffer.turn_id) == event.turn_id)
        {
            state.buffers.remove(&event.chat_id);
        }
        state.published_up_to = state.published_up_to.max(event.id);
        // No subscribers is not an error.
        let _ = self.tx.send(ChatStreamItem::Event(event));
    }

    pub(crate) fn publish_delta(&self, chat_id: ChatId, turn_id: ChatTurnId, text: &str) {
        let mut state = self.lock();
        let buffer = state
            .buffers
            .entry(chat_id)
            .or_insert_with(|| BufferedText {
                turn_id,
                text: String::new(),
            });
        if buffer.turn_id != turn_id {
            // A new turn: whatever was left over is stale.
            *buffer = BufferedText {
                turn_id,
                text: String::new(),
            };
        }
        buffer.text.push_str(text);
        let _ = self.tx.send(ChatStreamItem::TextDelta {
            chat_id,
            turn_id,
            text: text.to_owned(),
        });
    }

    /// Drop the buffered deltas of a turn that ended.
    pub(crate) fn clear_turn(&self, chat_id: ChatId, turn_id: ChatTurnId) {
        let mut state = self.lock();
        if state
            .buffers
            .get(&chat_id)
            .is_some_and(|buffer| buffer.turn_id == turn_id)
        {
            state.buffers.remove(&chat_id);
        }
    }

    pub(crate) fn publish_list(&self, item: ChatListItem) {
        let _ = self.tx.send(ChatStreamItem::ListChanged(item));
    }

    /// Whether [`ChatHub::seed`] still has to run.
    pub(crate) fn needs_seed(&self) -> bool {
        !self.lock().seeded
    }

    /// Take the highest stored event id as the published mark, once.
    pub(crate) fn seed(&self, latest_event_id: i64) {
        let mut state = self.lock();
        if !state.seeded {
            state.seeded = true;
            state.published_up_to = state.published_up_to.max(latest_event_id);
        }
    }

    pub(crate) fn join(&self, chat_id: ChatId) -> ChatJoin {
        let state = self.lock();
        ChatJoin {
            rx: self.tx.subscribe(),
            buffered: state.buffers.get(&chat_id).cloned(),
            published_up_to: state.published_up_to,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<ChatStreamItem> {
        self.tx.subscribe()
    }
}
