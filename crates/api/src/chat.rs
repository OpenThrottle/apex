//! Wire types of the `chat.*` methods (ADR-24).

use ot_domain::{Chat, ChatAccess, ChatEvent, ChatId, ChatTurn, ChatTurnId, CheckoutId};
use serde::{Deserialize, Serialize};

/// How many chats `chat.list` returns when the caller names no limit.
pub const CHAT_PAGE_DEFAULT: u32 = 50;
/// The most chats one `chat.list` call returns.
pub const CHAT_PAGE_MAX: u32 = 200;
/// How many turns `chat.turns` returns when the caller names no limit.
pub const CHAT_TURNS_DEFAULT: u32 = 20;
/// The most turns one `chat.turns` call returns.
pub const CHAT_TURNS_MAX: u32 = 100;

/// The page size `chat.list` uses for a requested `limit`.
#[must_use]
pub fn chat_page_limit(limit: Option<u32>) -> u32 {
    limit.map_or(CHAT_PAGE_DEFAULT, |limit| limit.clamp(1, CHAT_PAGE_MAX))
}

/// The page size `chat.turns` uses for a requested `limit`.
#[must_use]
pub fn chat_turns_limit(limit: Option<u32>) -> u32 {
    limit.map_or(CHAT_TURNS_DEFAULT, |limit| limit.clamp(1, CHAT_TURNS_MAX))
}

/// The composer's choices for a turn. Whatever is absent is the chat's last setting, or the
/// driver's default for a new chat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnSettings {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub access: Option<ChatAccess>,
    /// Registered checkout ids, the first being the working directory. Never paths.
    #[serde(default)]
    pub targets: Option<Vec<CheckoutId>>,
}

/// A turn and the events it produced, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnEvents {
    pub turn: ChatTurn,
    pub events: Vec<ChatEvent>,
}

/// What `chat.turns` returns: a window of a chat's turns, for the thread and "load earlier".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnsPage {
    /// The turns of this window in order, oldest first.
    pub turns: Vec<ChatTurnEvents>,
    /// Pass as `before` to load the turns before this window; `None` when this window starts at
    /// the chat's first turn.
    pub earlier: Option<i64>,
    /// The chat's latest event id as of before the turns were read: subscribe with it as `since`
    /// and merge by event id, so nothing falls between the load and the stream.
    pub last_event_id: i64,
}

/// What `chat.send` returns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSent {
    /// The chat, created by this call when none was named.
    pub chat: Chat,
    /// The turn that was added.
    pub turn: ChatTurn,
    /// True when the turn waits in the queue behind a running one; false when it runs now.
    pub queued: bool,
}

/// One message of `chat.subscribe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatStreamEvent {
    /// A stored event. Its `id` is the cursor: pass the last one seen as `since` to resume.
    Event { event: ChatEvent },
    /// A piece of the running turn's text, to append. Not stored; the turn's complete `text`
    /// event follows and supersedes it.
    Delta {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        text: String,
    },
    /// The running turn's text so far, to show in place of any partial text held for that turn.
    /// Sent once after the replay when joining mid-turn, and again after a lag.
    Snapshot {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        text: String,
    },
}
