//! The chat live channel (ADR-24): what `chat.subscribe` and `chat.subscribeList` stream.
//!
//! One `tokio::sync::broadcast` carries every [`ChatStreamItem`]: stored [`ChatEvent`]s (published
//! after their commit), text deltas (never stored), and changes to the sidebar. The hub also keeps
//! the running turn's deltas per chat, so a subscriber that joins mid-turn gets the text so far.
//! The broadcast only wakes subscribers; `chat_events` is the record, and a subscriber that lags
//! re-reads it.
//!
//! A running command's output is live only too: the hub keeps each running call's latest lines,
//! and sends them at most once per [`TOOL_OUTPUT_EVERY`], however fast the command prints.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ot_api::domain::{ChatEvent, ChatId, ChatListItem, ChatTurnId};
use tokio::sync::broadcast;

use crate::scrub::Scrubber;

/// How many unread items one subscriber may fall behind by. Deltas are frequent, so this is far
/// above the task-status channel's.
const CHAT_BUFFER: usize = 8192;

/// How often one call's output tail is sent, at most.
pub const TOOL_OUTPUT_EVERY: Duration = Duration::from_millis(300);
/// The most running calls of one chat whose tails are kept; the oldest goes first.
const MAX_TAILED_CALLS: usize = 16;
/// The `chat_events.kind` of a tool call's result, which supersedes the call's output tail.
const KIND_TOOL_RESULT: &str = "toolResult";

/// The `chat_events.kind` of a complete assistant text block. It supersedes the deltas before it.
pub const KIND_TEXT: &str = "text";
/// A turn was added (`chat.send`): payload `{"turn": ChatTurn}`.
pub const KIND_TURN_ADDED: &str = "turnAdded";
/// A turn changed (edited, send-now, cancel requested, started, settled): payload
/// `{"turn": ChatTurn}`. The runner writes this when it starts and settles a turn.
pub const KIND_TURN_UPDATED: &str = "turnUpdated";
/// A queued turn was removed: payload `{"turnId": ChatTurnId}`.
pub const KIND_TURN_REMOVED: &str = "turnRemoved";
/// Turns were hidden or brought back (Edit from here): a client reads the thread again.
/// The thread's goal changed: `{"goal": ChatGoal | null}`.
pub(crate) const KIND_GOAL_CHANGED: &str = "goalChanged";
pub(crate) const KIND_HISTORY_CHANGED: &str = "historyChanged";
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
    /// The latest lines of a running call, replacing those sent before. Never stored.
    ToolOutput(LiveOutput),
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
    /// The output tail of each call of the chat still running, oldest first.
    pub outputs: Vec<LiveOutput>,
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

/// A running call's latest output lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveOutput {
    pub chat_id: ChatId,
    pub turn_id: ChatTurnId,
    pub call_id: String,
    pub output: String,
}

#[derive(Debug)]
struct TailedCall {
    live: LiveOutput,
    sent_at: Option<Instant>,
    /// `live` holds lines no subscriber was sent.
    unsent: bool,
}

impl TailedCall {
    fn send_if_due(&mut self, tx: &broadcast::Sender<ChatStreamItem>, now: Instant) {
        let due = self
            .sent_at
            .is_none_or(|at| now.duration_since(at) >= TOOL_OUTPUT_EVERY);
        if self.unsent && due {
            self.unsent = false;
            self.sent_at = Some(now);
            let _ = tx.send(ChatStreamItem::ToolOutput(self.live.clone()));
        }
    }
}

#[derive(Debug, Default)]
struct HubState {
    buffers: HashMap<ChatId, BufferedText>,
    /// The end of a turn's deltas that may be the start of a secret's value, kept back until the next
    /// one tells. The complete text supersedes it.
    held: HashMap<ChatId, BufferedText>,
    outputs: HashMap<ChatId, Vec<TailedCall>>,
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
        if event.kind == KIND_TEXT && !state.held.is_empty() {
            state.held.remove(&event.chat_id);
        }
        if event.kind == KIND_TEXT
            && state
                .buffers
                .get(&event.chat_id)
                .is_some_and(|buffer| Some(buffer.turn_id) == event.turn_id)
        {
            state.buffers.remove(&event.chat_id);
        }
        if event.kind == KIND_TOOL_RESULT
            && let Some(call_id) = event.payload.get("id").and_then(|id| id.as_str())
            && let Some(calls) = state.outputs.get_mut(&event.chat_id)
        {
            calls.retain(|call| {
                call.live.call_id != call_id || Some(call.live.turn_id) != event.turn_id
            });
        }
        state.published_up_to = state.published_up_to.max(event.id);
        // No subscribers is not an error.
        let _ = self.tx.send(ChatStreamItem::Event(event));
    }

    /// Publish the next piece of a turn's text, without the values `scrubber` knows.
    pub(crate) fn publish_delta(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        text: &str,
        scrubber: Option<&Scrubber>,
    ) {
        let mut state = self.lock();
        let held = if state.held.is_empty() {
            None
        } else {
            state.held.remove(&chat_id)
        };
        let joined = held
            .filter(|held| held.turn_id == turn_id)
            .map(|held| held.text + text);
        let text = joined.as_deref().unwrap_or(text);
        let shown;
        let text = match scrubber {
            Some(scrubber) => {
                let (show, rest) = scrubber.stream(text);
                if !rest.is_empty() {
                    let held = BufferedText {
                        turn_id,
                        text: rest,
                    };
                    state.held.insert(chat_id, held);
                }
                if show.is_empty() {
                    return;
                }
                shown = show;
                shown.as_str()
            }
            None => text,
        };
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

    /// Keep `live` as its call's tail, and send it unless the call's was just sent: then
    /// [`ChatHub::flush_tool_output`] sends it when it is due.
    pub(crate) fn publish_tool_output(&self, live: LiveOutput) {
        let mut state = self.lock();
        let calls = state.outputs.entry(live.chat_id).or_default();
        let at = calls
            .iter()
            .position(|c| c.live.call_id == live.call_id && c.live.turn_id == live.turn_id);
        let at = match at {
            Some(at) if calls[at].live.output == live.output => return,
            Some(at) => {
                calls[at].live = live;
                calls[at].unsent = true;
                at
            }
            None => {
                if calls.len() >= MAX_TAILED_CALLS {
                    calls.remove(0);
                }
                calls.push(TailedCall {
                    live,
                    sent_at: None,
                    unsent: true,
                });
                calls.len() - 1
            }
        };
        calls[at].send_if_due(&self.tx, Instant::now());
    }

    /// Send the tails held back by the rate limit that are now due.
    pub(crate) fn flush_tool_output(&self) {
        let now = Instant::now();
        for call in self.lock().outputs.values_mut().flatten() {
            call.send_if_due(&self.tx, now);
        }
    }

    /// Drop the buffered deltas and output tails of a turn that ended.
    pub(crate) fn clear_turn(&self, chat_id: ChatId, turn_id: ChatTurnId) {
        let mut state = self.lock();
        if state
            .held
            .get(&chat_id)
            .is_some_and(|held| held.turn_id == turn_id)
        {
            state.held.remove(&chat_id);
        }
        if state
            .buffers
            .get(&chat_id)
            .is_some_and(|buffer| buffer.turn_id == turn_id)
        {
            state.buffers.remove(&chat_id);
        }
        if let Some(calls) = state.outputs.get_mut(&chat_id) {
            calls.retain(|call| call.live.turn_id != turn_id);
            if calls.is_empty() {
                state.outputs.remove(&chat_id);
            }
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
            outputs: state
                .outputs
                .get(&chat_id)
                .into_iter()
                .flatten()
                .map(|call| call.live.clone())
                .collect(),
            published_up_to: state.published_up_to,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<ChatStreamItem> {
        self.tx.subscribe()
    }
}
