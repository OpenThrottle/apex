//! The chat sidebar (ADR-24): Pinned, Today, Previous 7 days and Older, a running badge, unread
//! dots, rename, pin, archive, fork and delete with a short undo, the archived view, one-letter
//! shortcuts, keyset paging, and a live feed from `chat.subscribeList`.
//!
//! Both apps render each row's context menu from [`ChatRowView::actions`] (built by
//! [`ChatListScreen::row_actions`]), and send [`Event::ShortcutPressed`] (through
//! `Intent::ChatShortcut`) only while the list has focus and no text field is editing.
//!
//! The offline cache (ADR-16) keeps its first rows as a [`ChatListSnapshot`].

use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::Duration;

use ot_client::domain::{Chat, ChatAttention, ChatId, ChatListItem, DriverCapabilities};
use ot_client::{Cursor, Page};
use serde::{Deserialize, Serialize};

use crate::chat_ref::{self, ChatRefView, CopyActionView};
use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// How long a deleted chat can be brought back.
pub const UNDO_WINDOW: Duration = Duration::from_secs(5);

/// How long before the sidebar resubscribes after its stream ended on its own.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// How many of the sidebar's rows the offline cache keeps.
pub const CACHED_ROWS: usize = 100;

const DAY_MS: i64 = 86_400_000;

/// What the offline cache keeps of the sidebar: its first rows, in the daemon's order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatListSnapshot {
    pub rows: Vec<ChatListItem>,
}

/// Which section of the sidebar a chat sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatSectionKind {
    Pinned,
    Today,
    Previous7Days,
    Older,
}

impl ChatSectionKind {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Pinned => "Pinned",
            Self::Today => "Today",
            Self::Previous7Days => "Previous 7 days",
            Self::Older => "Older",
        }
    }
}

/// One entry of a row's context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowAction {
    Pin,
    Unpin,
    MarkUnread,
    MarkRead,
    Rename,
    Fork,
    Archive,
    Unarchive,
    Delete,
}

impl RowAction {
    /// The one-letter shortcut, upper-case.
    #[must_use]
    pub const fn shortcut(self) -> char {
        match self {
            Self::Pin | Self::Unpin => 'P',
            Self::MarkUnread | Self::MarkRead => 'U',
            Self::Rename => 'R',
            Self::Fork => 'F',
            Self::Archive | Self::Unarchive => 'A',
            Self::Delete => 'D',
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pin => "Pin",
            Self::Unpin => "Unpin",
            Self::MarkUnread => "Mark as unread",
            Self::MarkRead => "Mark as read",
            Self::Rename => "Rename",
            Self::Fork => "Fork",
            Self::Archive => "Archive",
            Self::Unarchive => "Unarchive",
            Self::Delete => "Delete",
        }
    }
}

/// A menu entry, ready to draw. A disabled entry stays in the menu and its shortcut does nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowActionView {
    pub id: RowAction,
    pub label: String,
    /// The shortcut letter, upper-case ("P").
    pub shortcut: String,
    pub destructive: bool,
    pub enabled: bool,
}

/// What can happen to the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Switch between the chat list and the archived view, and load the one switched to.
    ArchivedToggled,
    /// A menu entry was chosen for a chat.
    ActionTapped {
        chat_id: ChatId,
        action: RowAction,
    },
    /// A letter was typed with the list focused and no field editing. `selected` is the open chat.
    ShortcutPressed {
        key: char,
        selected: Option<ChatId>,
    },
    /// The rename field for a row opened.
    RenameStarted {
        chat_id: ChatId,
    },
    RenameCancelled,
    ArchiveTapped {
        chat_id: ChatId,
    },
    UnarchiveTapped {
        chat_id: ChatId,
    },
    MarkUnreadTapped {
        chat_id: ChatId,
    },
    MarkReadTapped {
        chat_id: ChatId,
    },
    ForkTapped {
        chat_id: ChatId,
    },
    /// A chat was archived (or, for the undo of an unarchive, archived again).
    Archived {
        chat: Chat,
    },
    Unarchived {
        chat: Chat,
    },
    /// The fork arrived: the app opens it.
    Forked {
        chat: Chat,
    },
    /// The sidebar came into view: load and follow it unless it is already live.
    Opened,
    /// Load the first page again and resubscribe.
    Refresh,
    /// Load the page after the last one.
    LoadMore,
    /// A page arrived. `generation` and `more` echo [`Effect::LoadChats`].
    Loaded {
        generation: u64,
        more: bool,
        page: Page<ChatListItem>,
    },
    LoadFailed {
        generation: u64,
        more: bool,
        failure: ClientFailure,
    },
    /// The list stream is established. `generation` echoes [`Effect::SubscribeChatList`].
    Subscribed {
        generation: u64,
    },
    SubscribeFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// A chat changed: created, renamed, pinned, deleted, restored, or a turn started or ended.
    Changed {
        generation: u64,
        item: ChatListItem,
    },
    /// The stream ended on its own (the client fell behind, or the connection broke).
    StreamEnded {
        generation: u64,
    },
    RenameTapped {
        chat_id: ChatId,
        title: String,
    },
    PinTapped {
        chat_id: ChatId,
        pinned: bool,
    },
    DeleteTapped {
        chat_id: ChatId,
    },
    UndoTapped,
    /// The undo window of the delete numbered `token` is over.
    UndoExpired {
        token: u64,
    },
    /// A rename or pin went through.
    Updated {
        chat: Chat,
    },
    Deleted {
        chat: Chat,
    },
    Restored {
        chat: Chat,
    },
    ActionFailed {
        message: Option<String>,
    },
    /// The local time zone, as seconds east of UTC: where "Today" starts.
    SetUtcOffset(i32),
}

/// One chat row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatRowView {
    pub id: String,
    pub title: String,
    pub pinned: bool,
    /// A turn is running: show a badge.
    pub running: bool,
    pub updated_at_ms: i64,
    /// A turn finished since the chat was last read, or it was marked unread.
    pub unread: bool,
    /// A schedule made this chat (D3): draw a small "Scheduled" marker.
    pub scheduled: bool,
    /// The schedule that made it; open it with `Intent::OpenSchedule`.
    pub schedule_id: Option<String>,
    /// The schedule's name, for the marker's hover text and secondary line. `None` until the
    /// schedules list has loaded: say just "Scheduled".
    pub schedule_name: Option<String>,
    /// The conversation open next to the list.
    pub selected: bool,
    /// The context menu, in order.
    pub actions: Vec<RowActionView>,
    /// The menu's "Copy …" entries, after `actions`: the UI copies their text itself.
    pub copy_actions: Vec<CopyActionView>,
    pub can_rename: bool,
    pub can_pin: bool,
    pub can_delete: bool,
    /// Why Delete does nothing, when it does not.
    pub delete_disabled_reason: Option<String>,
}

/// A titled run of rows.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatSectionView {
    pub kind: ChatSectionKind,
    pub title: String,
    pub rows: Vec<ChatRowView>,
}

/// The "Deleted … Undo" affordance, shown for [`UNDO_WINDOW`].
#[derive(Clone, Debug, PartialEq)]
pub struct UndoView {
    pub chat_id: String,
    pub message: String,
    pub seconds: u32,
    /// Undo is on its way to the daemon.
    pub restoring: bool,
}

/// The sidebar, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatListView {
    pub sections: Vec<ChatSectionView>,
    pub row_count: u32,
    pub running_count: u32,
    pub loading: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub loading_more: bool,
    /// New chat, rename, pin and delete work (the daemon is reachable).
    pub can_write: bool,
    pub write_disabled_reason: Option<String>,
    pub undo: Option<UndoView>,
    pub selected_id: Option<String>,
    /// The daemon is unreachable: this is the last loaded state.
    pub stale: bool,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// The list shows the archived chats, not the chat list. The UI renders the way back.
    pub archived: bool,
    /// The row whose title is being edited, after Rename (menu or `R`).
    pub renaming_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UndoKind {
    Delete,
    Archive,
    Unarchive,
}

#[derive(Debug)]
struct Undo {
    chat_id: ChatId,
    title: String,
    kind: UndoKind,
    token: u64,
    restoring: bool,
    started_ms: i64,
}

/// The sidebar's model.
#[derive(Debug)]
pub struct ChatListScreen {
    /// In the daemon's order: pinned first, then newest activity first.
    rows: Vec<ChatListItem>,
    next: Option<Cursor>,
    generation: u64,
    sub_generation: u64,
    loading: bool,
    loading_more: bool,
    loaded: bool,
    /// The list stream is established.
    live: bool,
    opened: bool,
    online: bool,
    error: Option<String>,
    undo: Option<Undo>,
    undo_token: u64,
    utc_offset_secs: i32,
    clock: Clock,
    /// The archived view is showing.
    archived: bool,
    /// The row being renamed.
    renaming: Option<ChatId>,
    /// The drivers that can fork a chat.
    fork_drivers: HashSet<String>,
    /// The conversation the user is looking at: it never shows unread.
    open_chat: Option<ChatId>,
    /// The open chat the user marked unread themselves: left unread until they look away.
    manual_unread: Option<ChatId>,
    /// The open chat whose markRead is on its way, so one unread item sends it once.
    reading: Option<ChatId>,
}

/// The daemon's order: pinned first (the archived view ignores pin), then newest activity first.
fn sort_key(item: &ChatListItem, archived: bool) -> (Reverse<bool>, Reverse<i64>, Reverse<ChatId>) {
    (
        Reverse(item.chat.pinned && !archived),
        Reverse(item.chat.updated_at.0),
        Reverse(item.chat.id),
    )
}

impl ChatListScreen {
    #[must_use]
    pub fn new(clock: Clock) -> Self {
        Self {
            rows: Vec::new(),
            next: None,
            generation: 0,
            sub_generation: 0,
            loading: false,
            loading_more: false,
            loaded: false,
            live: false,
            opened: false,
            online: false,
            error: None,
            undo: None,
            undo_token: 0,
            utc_offset_secs: 0,
            clock,
            archived: false,
            renaming: None,
            fork_drivers: HashSet::new(),
            open_chat: None,
            manual_unread: None,
            reading: None,
        }
    }

    /// Which drivers can fork, from `chat.capabilities`.
    pub(crate) fn set_capabilities(&mut self, capabilities: &[DriverCapabilities]) {
        self.fork_drivers = capabilities
            .iter()
            .filter(|c| c.fork)
            .map(|c| c.id.clone())
            .collect();
    }

    /// The conversation on screen changed (`None`: none, or a new chat). Opening an unread chat
    /// reads it.
    pub(crate) fn set_open_chat(&mut self, id: Option<ChatId>) -> Vec<Effect> {
        if self.open_chat == id {
            return Vec::new();
        }
        self.open_chat = id;
        self.manual_unread = None;
        self.reading = None;
        self.read_open_chat()
    }

    /// Mark the open chat read when it is unread, unless the user marked it so just now.
    fn read_open_chat(&mut self) -> Vec<Effect> {
        match self.open_chat {
            Some(chat_id)
                if self.online
                    && self.manual_unread != Some(chat_id)
                    && self.reading != Some(chat_id)
                    && self.chat(chat_id).is_some_and(|row| row.chat.unread) =>
            {
                self.reading = Some(chat_id);
                vec![Effect::MarkChatRead { chat_id }]
            }
            _ => Vec::new(),
        }
    }

    /// The context menu of a row: Claude's order. The archived view has Unarchive for Archive and
    /// no Pin.
    #[must_use]
    pub fn row_actions(&self, item: &ChatListItem) -> Vec<RowActionView> {
        let online = self.online;
        let entry = |id: RowAction, destructive: bool, enabled: bool| RowActionView {
            id,
            label: id.label().to_owned(),
            shortcut: id.shortcut().to_string(),
            destructive,
            enabled,
        };
        let can_fork =
            self.fork_drivers.contains(&item.chat.driver) && item.chat.resume_session_id.is_some();
        let mut actions = Vec::new();
        if !self.archived {
            let id = if item.chat.pinned {
                RowAction::Unpin
            } else {
                RowAction::Pin
            };
            actions.push(entry(id, false, online));
        }
        actions.push(entry(
            if item.chat.unread {
                RowAction::MarkRead
            } else {
                RowAction::MarkUnread
            },
            false,
            online,
        ));
        actions.push(entry(RowAction::Rename, false, online));
        actions.push(entry(RowAction::Fork, false, online && can_fork));
        actions.push(entry(
            if self.archived {
                RowAction::Unarchive
            } else {
                RowAction::Archive
            },
            false,
            online,
        ));
        actions.push(entry(RowAction::Delete, true, online && !item.running));
        actions
    }

    /// Run the menu entry `action` on a chat, if it is offered and enabled.
    fn run_action(&mut self, chat_id: ChatId, action: RowAction) -> Vec<Effect> {
        let Some(row) = self.chat(chat_id) else {
            return Vec::new();
        };
        if !self
            .row_actions(row)
            .iter()
            .any(|a| a.id == action && a.enabled)
        {
            return Vec::new();
        }
        let event = match action {
            RowAction::Pin => Event::PinTapped {
                chat_id,
                pinned: true,
            },
            RowAction::Unpin => Event::PinTapped {
                chat_id,
                pinned: false,
            },
            RowAction::MarkUnread => Event::MarkUnreadTapped { chat_id },
            RowAction::MarkRead => Event::MarkReadTapped { chat_id },
            RowAction::Rename => Event::RenameStarted { chat_id },
            RowAction::Fork => Event::ForkTapped { chat_id },
            RowAction::Archive => Event::ArchiveTapped { chat_id },
            RowAction::Unarchive => Event::UnarchiveTapped { chat_id },
            RowAction::Delete => Event::DeleteTapped { chat_id },
        };
        self.update(event)
    }

    fn offer_undo(&mut self, chat: &Chat, kind: UndoKind) -> Vec<Effect> {
        self.undo_token += 1;
        self.undo = Some(Undo {
            chat_id: chat.id,
            title: chat.title.clone(),
            kind,
            token: self.undo_token,
            restoring: false,
            started_ms: self.clock.now_ms(),
        });
        vec![Effect::ExpireUndo {
            token: self.undo_token,
            delay: UNDO_WINDOW,
        }]
    }

    /// An archive or unarchive went through: it was the undo of the toast on screen, or a new
    /// action to offer an undo for.
    fn archive_settled(&mut self, chat: Chat, kind: UndoKind) -> Vec<Effect> {
        self.error = None;
        let was_undo = self
            .undo
            .as_ref()
            .is_some_and(|undo| undo.chat_id == chat.id && undo.restoring);
        let (running, attention) = self.state_of(chat.id);
        self.upsert(ChatListItem {
            chat: chat.clone(),
            running,
            attention,
        });
        if was_undo {
            self.undo = None;
            Vec::new()
        } else {
            self.offer_undo(&chat, kind)
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.loading_more = false;
            self.live = false;
        }
    }

    /// Show `snapshot`, from the offline cache, until the first load replaces it. Whether a chat
    /// was running is not known any more, so none shows as running. A restored screen shows the
    /// chat list, not the archived view, so archived chats (a snapshot taken while the archived
    /// view was open) are left out.
    pub(crate) fn restore(&mut self, snapshot: ChatListSnapshot) {
        self.archived = false;
        self.rows = snapshot
            .rows
            .into_iter()
            .filter(|item| item.chat.deleted_at.is_none() && item.chat.archived_at.is_none())
            .map(|item| ChatListItem {
                running: false,
                attention: ChatAttention::Idle,
                ..item
            })
            .collect();
        self.rows.sort_by_key(|row| sort_key(row, false));
        self.next = None;
    }

    /// What the offline cache keeps: the first [`CACHED_ROWS`] rows.
    pub(crate) fn snapshot(&self) -> ChatListSnapshot {
        ChatListSnapshot {
            rows: self.rows.iter().take(CACHED_ROWS).cloned().collect(),
        }
    }

    /// The loaded chat with `id`, if any.
    /// Every chat the list holds, in its order.
    pub(crate) fn rows(&self) -> &[ChatListItem] {
        &self.rows
    }

    pub(crate) fn chat(&self, id: ChatId) -> Option<&ChatListItem> {
        self.rows.iter().find(|row| row.chat.id == id)
    }

    /// Whether the sidebar was ever opened, so it should follow reconnects.
    pub(crate) const fn is_open(&self) -> bool {
        self.opened
    }

    /// Insert or replace a chat (a send created or moved it). `runs_now`: the send started a
    /// turn; a chat already running stays running.
    pub(crate) fn upsert_chat(&mut self, chat: Chat, runs_now: bool) {
        let (was_running, attention) = self.state_of(chat.id);
        let running = runs_now || was_running;
        let attention = match attention {
            ChatAttention::Idle if runs_now => ChatAttention::Working,
            kept => kept,
        };
        self.upsert(ChatListItem {
            chat,
            running,
            attention,
        });
    }

    /// The running flag and attention a known chat has; idle for one not listed.
    fn state_of(&self, id: ChatId) -> (bool, ChatAttention) {
        self.chat(id).map_or((false, ChatAttention::Idle), |row| {
            (row.running, row.attention)
        })
    }

    fn refresh(&mut self, delay: Duration) -> Vec<Effect> {
        // Opened offline: the reconnect loads it.
        self.opened = true;
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.sub_generation += 1;
        self.loading = true;
        self.loading_more = false;
        self.live = false;
        vec![
            Effect::SubscribeChatList {
                generation: self.sub_generation,
                delay,
                archived: self.archived,
            },
            Effect::LoadChats {
                after: None,
                generation: self.generation,
                archived: self.archived,
            },
        ]
    }

    fn upsert(&mut self, item: ChatListItem) {
        let id = item.chat.id;
        if !item.chat.unread && self.reading == Some(id) {
            self.reading = None;
        }
        // The stream sends every change: a chat belongs to this view only while it is not deleted
        // and its archived state is the view's.
        if item.chat.deleted_at.is_some() || item.chat.archived_at.is_some() != self.archived {
            self.rows.retain(|row| row.chat.id != id);
            return;
        }
        if let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == id) {
            *row = item;
        } else {
            // Past the last loaded page: the next page brings it in its place.
            let archived = self.archived;
            let beyond = self.next.is_some()
                && self
                    .rows
                    .last()
                    .is_some_and(|last| sort_key(&item, archived) > sort_key(last, archived));
            if beyond {
                return;
            }
            self.rows.push(item);
        }
        self.sort();
    }

    fn sort(&mut self) {
        let archived = self.archived;
        self.rows.sort_by_key(|row| sort_key(row, archived));
    }

    fn remove(&mut self, id: ChatId) {
        self.rows.retain(|row| row.chat.id != id);
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                if self.opened && self.loaded && self.live {
                    Vec::new()
                } else {
                    self.refresh(Duration::ZERO)
                }
            }
            Event::Refresh => self.refresh(Duration::ZERO),
            Event::ArchivedToggled => {
                self.archived = !self.archived;
                self.rows.clear();
                self.next = None;
                self.loaded = false;
                self.error = None;
                self.renaming = None;
                self.refresh(Duration::ZERO)
            }
            Event::ActionTapped { chat_id, action } => self.run_action(chat_id, action),
            Event::ShortcutPressed { key, selected } => {
                let Some(chat_id) = selected else {
                    return Vec::new();
                };
                if self.renaming.is_some() {
                    return Vec::new();
                }
                let key = key.to_ascii_uppercase();
                let action = self.chat(chat_id).and_then(|row| {
                    self.row_actions(row)
                        .into_iter()
                        .find(|a| a.shortcut.starts_with(key))
                        .map(|a| a.id)
                });
                match action {
                    Some(action) => self.run_action(chat_id, action),
                    None => Vec::new(),
                }
            }
            Event::RenameStarted { chat_id } => {
                if self.online && self.chat(chat_id).is_some() {
                    self.renaming = Some(chat_id);
                }
                Vec::new()
            }
            Event::RenameCancelled => {
                self.renaming = None;
                Vec::new()
            }
            Event::ArchiveTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                vec![Effect::ArchiveChat { chat_id }]
            }
            Event::UnarchiveTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                vec![Effect::UnarchiveChat { chat_id }]
            }
            Event::MarkUnreadTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                if self.open_chat == Some(chat_id) {
                    self.manual_unread = Some(chat_id);
                }
                vec![Effect::MarkChatUnread { chat_id }]
            }
            Event::MarkReadTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                if self.manual_unread == Some(chat_id) {
                    self.manual_unread = None;
                }
                vec![Effect::MarkChatRead { chat_id }]
            }
            Event::ForkTapped { chat_id } => match self.chat(chat_id) {
                Some(row)
                    if self.online
                        && self.fork_drivers.contains(&row.chat.driver)
                        && row.chat.resume_session_id.is_some() =>
                {
                    vec![Effect::ForkChat { chat_id }]
                }
                _ => Vec::new(),
            },
            Event::Archived { chat } => self.archive_settled(chat, UndoKind::Archive),
            Event::Unarchived { chat } => self.archive_settled(chat, UndoKind::Unarchive),
            Event::Forked { chat } => {
                self.error = None;
                self.upsert(ChatListItem {
                    chat,
                    running: false,
                    attention: ChatAttention::Idle,
                });
                Vec::new()
            }
            Event::LoadMore => match &self.next {
                Some(after) if self.online && !self.loading && !self.loading_more => {
                    self.loading_more = true;
                    vec![Effect::LoadChats {
                        after: Some(after.clone()),
                        generation: self.generation,
                        archived: self.archived,
                    }]
                }
                _ => Vec::new(),
            },
            Event::Loaded {
                generation,
                more,
                page,
            } => {
                if generation != self.generation || (more && !self.loading_more) {
                    return Vec::new();
                }
                self.next = page.next;
                self.error = None;
                if more {
                    self.loading_more = false;
                    for item in page.items {
                        if self.rows.iter().all(|row| row.chat.id != item.chat.id) {
                            self.rows.push(item);
                        }
                    }
                } else {
                    self.loading = false;
                    self.loaded = true;
                    self.rows = page.items;
                }
                self.sort();
                self.read_open_chat()
            }
            Event::LoadFailed {
                generation,
                more,
                failure,
            } => {
                if generation == self.generation {
                    if more {
                        self.loading_more = false;
                    } else {
                        self.loading = false;
                    }
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Subscribed { generation } => {
                if generation == self.sub_generation {
                    self.live = true;
                }
                Vec::new()
            }
            Event::SubscribeFailed {
                generation,
                failure,
            } => {
                if generation == self.sub_generation {
                    self.live = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Changed { generation, item } => {
                if generation != self.sub_generation {
                    return Vec::new();
                }
                // A new turn on a chat marked unread by hand ends the hold.
                if item.running && self.manual_unread == Some(item.chat.id) {
                    self.manual_unread = None;
                }
                self.upsert(item);
                // A turn settled on the chat being looked at: it is read already.
                self.read_open_chat()
            }
            Event::StreamEnded { generation } => {
                if generation == self.sub_generation && self.online && self.opened {
                    self.refresh(RESUBSCRIBE_DELAY)
                } else {
                    Vec::new()
                }
            }
            Event::RenameTapped { chat_id, title } => {
                self.renaming = None;
                let title = title.trim().to_owned();
                if !self.online || title.is_empty() || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                vec![Effect::RenameChat { chat_id, title }]
            }
            Event::PinTapped { chat_id, pinned } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                vec![Effect::PinChat { chat_id, pinned }]
            }
            Event::DeleteTapped { chat_id } => {
                let Some(row) = self.chat(chat_id) else {
                    return Vec::new();
                };
                if !self.online {
                    return Vec::new();
                }
                if row.running {
                    self.error = Some("Stop the thread before deleting it".to_owned());
                    return Vec::new();
                }
                vec![Effect::DeleteChat { chat_id }]
            }
            Event::UndoTapped => match &mut self.undo {
                Some(undo) if self.online && !undo.restoring => {
                    undo.restoring = true;
                    let chat_id = undo.chat_id;
                    vec![match undo.kind {
                        UndoKind::Delete => Effect::RestoreChat { chat_id },
                        UndoKind::Archive => Effect::UnarchiveChat { chat_id },
                        UndoKind::Unarchive => Effect::ArchiveChat { chat_id },
                    }]
                }
                _ => Vec::new(),
            },
            Event::UndoExpired { token } => {
                if self.undo.as_ref().is_some_and(|undo| undo.token == token) {
                    self.undo = None;
                }
                Vec::new()
            }
            Event::Updated { chat } => {
                self.error = None;
                let (running, attention) = self.state_of(chat.id);
                self.upsert(ChatListItem {
                    chat,
                    running,
                    attention,
                });
                self.read_open_chat()
            }
            Event::Deleted { chat } => {
                self.error = None;
                self.remove(chat.id);
                self.offer_undo(&chat, UndoKind::Delete)
            }
            Event::Restored { chat } => {
                self.error = None;
                if self
                    .undo
                    .as_ref()
                    .is_some_and(|undo| undo.chat_id == chat.id)
                {
                    self.undo = None;
                }
                self.upsert(ChatListItem {
                    chat,
                    running: false,
                    attention: ChatAttention::Idle,
                });
                Vec::new()
            }
            Event::ActionFailed { message } => {
                self.reading = None;
                if let Some(undo) = &mut self.undo {
                    undo.restoring = false;
                }
                self.error = message;
                Vec::new()
            }
            Event::SetUtcOffset(seconds) => {
                self.utc_offset_secs = seconds;
                Vec::new()
            }
        }
    }

    fn section_of(&self, item: &ChatListItem, now_ms: i64) -> ChatSectionKind {
        if item.chat.pinned && !self.archived {
            return ChatSectionKind::Pinned;
        }
        let offset = i64::from(self.utc_offset_secs) * 1000;
        let day = |ms: i64| (ms + offset).div_euclid(DAY_MS);
        match day(now_ms) - day(item.chat.updated_at.0) {
            ..=0 => ChatSectionKind::Today,
            1..=7 => ChatSectionKind::Previous7Days,
            _ => ChatSectionKind::Older,
        }
    }

    /// Every chat in the list, by id and title, for naming the chips pasted into a composer.
    #[must_use]
    pub fn chat_refs(&self) -> Vec<ChatRefView> {
        self.rows
            .iter()
            .map(|item| ChatRefView {
                id: item.chat.id.to_string(),
                title: item.chat.title.clone(),
            })
            .collect()
    }

    /// The sidebar as a UI draws it; `selected` is the conversation open beside it.
    #[must_use]
    pub fn view(&self, selected: Option<ChatId>) -> ChatListView {
        let now = self.clock.now_ms();
        let mut sections: Vec<ChatSectionView> = Vec::new();
        for item in &self.rows {
            let kind = self.section_of(item, now);
            let row = ChatRowView {
                id: item.chat.id.to_string(),
                title: if item.chat.title.trim().is_empty() {
                    "New thread".to_owned()
                } else {
                    item.chat.title.clone()
                },
                pinned: item.chat.pinned,
                running: item.running,
                updated_at_ms: item.chat.updated_at.0,
                unread: item.chat.unread,
                scheduled: item.chat.schedule_id.is_some(),
                schedule_id: item.chat.schedule_id.map(|id| id.to_string()),
                schedule_name: None,
                selected: selected == Some(item.chat.id),
                actions: self.row_actions(item),
                copy_actions: chat_ref::copy_actions(&item.chat.id, item.chat.pr_url.as_deref()),
                can_rename: self.online,
                can_pin: self.online,
                can_delete: self.online && !item.running,
                delete_disabled_reason: if !self.online {
                    Some(OFFLINE_REASON.to_owned())
                } else if item.running {
                    Some("Stop the thread before deleting it".to_owned())
                } else {
                    None
                },
            };
            match sections.last_mut() {
                Some(section) if section.kind == kind => section.rows.push(row),
                _ => sections.push(ChatSectionView {
                    kind,
                    title: kind.title().to_owned(),
                    rows: vec![row],
                }),
            }
        }
        let undo = self.undo.as_ref().map(|undo| {
            let elapsed = now.saturating_sub(undo.started_ms).max(0);
            let left = (i64::try_from(UNDO_WINDOW.as_millis()).unwrap_or(0) - elapsed).max(0);
            let verb = match undo.kind {
                UndoKind::Delete => "Deleted",
                UndoKind::Archive => "Archived",
                UndoKind::Unarchive => "Unarchived",
            };
            UndoView {
                chat_id: undo.chat_id.to_string(),
                message: format!("{verb} “{}”", undo.title),
                seconds: u32::try_from((left + 999) / 1000).unwrap_or(0),
                restoring: undo.restoring,
            }
        });
        ChatListView {
            row_count: u32::try_from(self.rows.len()).unwrap_or(u32::MAX),
            running_count: u32::try_from(self.rows.iter().filter(|r| r.running).count())
                .unwrap_or(u32::MAX),
            sections,
            loading: self.loading,
            has_more: self.next.is_some(),
            can_load_more: self.next.is_some()
                && self.online
                && !self.loading
                && !self.loading_more,
            loading_more: self.loading_more,
            can_write: self.online,
            write_disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            undo,
            selected_id: selected.map(|id| id.to_string()),
            stale: !self.online,
            empty_message: (self.rows.is_empty() && !self.loading).then(|| {
                if self.loaded && self.archived {
                    "No archived threads.".to_owned()
                } else if self.loaded {
                    "No threads yet. Start one with New thread.".to_owned()
                } else if self.online {
                    "Loading threads…".to_owned()
                } else {
                    "Connect to the daemon to see your threads.".to_owned()
                }
            }),
            banner: self.error.clone(),
            banner_tone: Tone::Danger,
            archived: self.archived,
            renaming_id: self.renaming.map(|id| id.to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{ChatAccess, UnixMillis};

    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    pub(crate) fn chat(title: &str, updated: i64, pinned: bool) -> Chat {
        Chat {
            id: ChatId::new_v7(),
            title: title.to_owned(),
            title_set_by_user: false,
            pinned,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            resume_session_id: None,
            schedule_id: None,
            deleted_at: None,
            archived_at: None,
            unread: false,
            forked_from_chat_id: None,
            parent_chat_id: None,
            pr_url: None,
            created_at: UnixMillis(updated),
            updated_at: UnixMillis(updated),
        }
    }

    fn item(title: &str, updated: i64, pinned: bool, running: bool) -> ChatListItem {
        ChatListItem {
            chat: chat(title, updated, pinned),
            running,
            attention: if running {
                ChatAttention::Working
            } else {
                ChatAttention::Idle
            },
        }
    }

    fn screen() -> ChatListScreen {
        let mut screen = ChatListScreen::new(Clock::fixed(NOW));
        screen.set_online(true);
        screen
    }

    fn load(screen: &mut ChatListScreen, items: Vec<ChatListItem>, next: Option<Cursor>) {
        let effects = screen.update(Event::Opened);
        assert_eq!(effects.len(), 2);
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: Page { items, next },
        });
    }

    fn titles(view: &ChatListView) -> Vec<(String, Vec<String>)> {
        view.sections
            .iter()
            .map(|s| {
                (
                    s.title.clone(),
                    s.rows.iter().map(|r| r.title.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_row_with_a_stored_pr_offers_its_link_without_being_opened() {
        let mut screen = screen();
        let mut with_pr = item("Shipped", NOW - HOUR, false, false);
        with_pr.chat.pr_url = Some("https://github.com/o/r/pull/7".to_owned());
        let without = item("Talked", NOW - 2 * HOUR, false, false);
        load(&mut screen, vec![with_pr, without], None);
        let view = screen.view(None);
        let labels = |title: &str| -> Vec<String> {
            view.sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|row| row.title == title)
                .map(|row| row.copy_actions.iter().map(|a| a.label.clone()).collect())
                .unwrap_or_default()
        };
        assert_eq!(labels("Shipped"), ["Copy PR Link", "Copy Link", "Copy ID"]);
        assert_eq!(labels("Talked"), ["Copy Link", "Copy ID"]);
    }

    #[test]
    fn a_snapshot_restores_the_rows_offline_and_the_first_load_replaces_them() {
        let mut first = screen();
        let pinned = item("Pinned", NOW - HOUR, true, true);
        let rows: Vec<ChatListItem> = std::iter::once(pinned.clone())
            .chain((0..CACHED_ROWS).map(|n| {
                item(
                    &format!("chat {n}"),
                    NOW - 2 * HOUR - i64::try_from(n).unwrap_or(0),
                    false,
                    false,
                )
            }))
            .collect();
        load(&mut first, rows.clone(), None);
        let snapshot = first.snapshot();
        assert_eq!(snapshot.rows, rows[..CACHED_ROWS]);

        let mut restored = ChatListScreen::new(Clock::fixed(NOW));
        restored.restore(snapshot);
        let view = restored.view(None);
        assert!(view.stale && !view.can_write && view.empty_message.is_none());
        assert_eq!(view.row_count, u32::try_from(CACHED_ROWS).unwrap_or(0));
        assert_eq!(
            view.running_count, 0,
            "a cached chat is not known to be running"
        );
        assert_eq!(view.sections[0].rows[0].title, "Pinned");

        restored.set_online(true);
        load(&mut restored, vec![pinned], None);
        assert_eq!(restored.view(None).row_count, 1);
    }

    #[test]
    fn rows_group_by_age_relative_to_the_clock() {
        let mut screen = screen();
        let items = vec![
            item("pinned old", NOW - 40 * 24 * HOUR, true, false),
            item("just now", NOW - HOUR, false, true),
            item("yesterday", NOW - 20 * HOUR, false, false),
            item("last week", NOW - 7 * 24 * HOUR, false, false),
            item("ancient", NOW - 9 * 24 * HOUR, false, false),
        ];
        load(&mut screen, items, None);
        let view = screen.view(None);
        assert_eq!(
            titles(&view),
            [
                ("Pinned".to_owned(), vec!["pinned old".to_owned()]),
                ("Today".to_owned(), vec!["just now".to_owned()]),
                (
                    "Previous 7 days".to_owned(),
                    vec!["yesterday".to_owned(), "last week".to_owned()]
                ),
                ("Older".to_owned(), vec!["ancient".to_owned()]),
            ]
        );
        assert_eq!(view.running_count, 1);
        assert!(view.sections[1].rows[0].running);
        assert!(!view.sections[1].rows[0].can_delete);
        assert!(view.empty_message.is_none());
    }

    #[test]
    fn today_follows_the_local_time_zone() {
        let mut screen = screen();
        // 20:00 UTC on some day is already tomorrow at UTC+5.
        let midnight_utc = NOW - NOW.rem_euclid(DAY_MS);
        let last_night = midnight_utc - 4 * HOUR;
        let clock_now = midnight_utc + HOUR;
        screen.clock = Clock::fixed(clock_now);
        load(
            &mut screen,
            vec![item("late", last_night, false, false)],
            None,
        );
        assert_eq!(
            screen.view(None).sections[0].kind,
            ChatSectionKind::Previous7Days
        );
        screen.update(Event::SetUtcOffset(-5 * 3600));
        assert_eq!(screen.view(None).sections[0].kind, ChatSectionKind::Today);
    }

    #[test]
    fn the_stream_upserts_re_sorts_and_removes_and_resubscribes_after_it_ends() {
        let mut screen = screen();
        let a = item("a", NOW - 3 * HOUR, false, false);
        let b = item("b", NOW - 2 * HOUR, false, false);
        let a_id = a.chat.id;
        load(&mut screen, vec![b, a.clone()], None);
        let sub = screen.sub_generation;
        screen.update(Event::Subscribed { generation: sub });
        assert!(screen.live);
        assert_eq!(screen.update(Event::Opened), [], "live: nothing to do");

        // `a` starts running and moves to the top; a new chat appears.
        let mut moved = a;
        moved.chat.updated_at = UnixMillis(NOW - HOUR);
        moved.running = true;
        screen.update(Event::Changed {
            generation: sub,
            item: moved,
        });
        let fresh = item("c", NOW - 30 * 60_000, false, false);
        screen.update(Event::Changed {
            generation: sub,
            item: fresh,
        });
        let view = screen.view(Some(a_id));
        assert_eq!(titles(&view)[0].1, ["c", "a", "b"]);
        assert!(view.sections[0].rows[1].running && view.sections[0].rows[1].selected);

        // Stale generations are ignored; a deletion removes the row.
        screen.update(Event::Changed {
            generation: sub + 7,
            item: item("ghost", NOW, false, false),
        });
        let mut gone = screen.rows[0].clone();
        gone.chat.deleted_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: gone,
        });
        assert_eq!(screen.view(None).row_count, 2);

        // The stream ends: list again and resubscribe, after a pause.
        let effects = screen.update(Event::StreamEnded { generation: sub });
        assert_eq!(
            effects,
            [
                Effect::SubscribeChatList {
                    generation: sub + 1,
                    delay: RESUBSCRIBE_DELAY,
                    archived: false
                },
                Effect::LoadChats {
                    after: None,
                    generation: screen.generation,
                    archived: false
                }
            ]
        );
        assert_eq!(screen.update(Event::StreamEnded { generation: sub }), []);
    }

    #[test]
    fn load_more_follows_the_keyset_cursor_and_an_unloaded_chat_waits_for_its_page() {
        let mut screen = screen();
        let first = item("first", NOW - HOUR, false, false);
        let cursor = Cursor::for_chat(false, first.chat.updated_at, first.chat.id);
        load(&mut screen, vec![first], Some(cursor.clone()));
        let view = screen.view(None);
        assert!(view.can_load_more && view.has_more);
        assert_eq!(
            screen.update(Event::LoadMore),
            [Effect::LoadChats {
                after: Some(cursor),
                generation: screen.generation,
                archived: false
            }]
        );
        assert_eq!(screen.update(Event::LoadMore), [], "one page at a time");

        // An old chat touched on another client belongs to a page not loaded yet.
        let sub = screen.sub_generation;
        screen.update(Event::Changed {
            generation: sub,
            item: item("elsewhere", NOW - 30 * 24 * HOUR, false, false),
        });
        assert_eq!(screen.view(None).row_count, 1);

        let older = item("older", NOW - 2 * HOUR, false, false);
        let dup = screen.rows[0].clone();
        screen.update(Event::Loaded {
            generation: screen.generation,
            more: true,
            page: Page {
                items: vec![dup, older],
                next: None,
            },
        });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2);
        assert!(!view.has_more && !view.can_load_more);
    }

    #[test]
    fn delete_removes_at_once_and_undo_restores_until_it_expires() {
        let mut screen = screen();
        let doomed = item("doomed", NOW - HOUR, false, false);
        let id = doomed.chat.id;
        load(
            &mut screen,
            vec![doomed.clone(), item("stays", NOW - 2 * HOUR, false, false)],
            None,
        );
        assert_eq!(
            screen.update(Event::DeleteTapped { chat_id: id }),
            [Effect::DeleteChat { chat_id: id }]
        );
        let mut deleted = doomed.chat.clone();
        deleted.deleted_at = Some(UnixMillis(NOW));
        let effects = screen.update(Event::Deleted { chat: deleted });
        assert_eq!(
            effects,
            [Effect::ExpireUndo {
                token: 1,
                delay: UNDO_WINDOW
            }]
        );
        let view = screen.view(None);
        assert_eq!(view.row_count, 1);
        let undo = view.undo.expect("undo offered");
        assert_eq!(undo.message, "Deleted “doomed”");
        assert_eq!(undo.seconds, 5);

        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::RestoreChat { chat_id: id }]
        );
        assert_eq!(screen.update(Event::UndoTapped), [], "once");
        screen.update(Event::Restored { chat: doomed.chat });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2);
        assert!(view.undo.is_none());

        // A second delete replaces the first's undo; the first's timer is then a no-op.
        screen.update(Event::Deleted {
            chat: screen.rows[0].chat.clone(),
        });
        screen.update(Event::Deleted {
            chat: screen.rows[0].chat.clone(),
        });
        screen.update(Event::UndoExpired { token: 2 });
        assert!(screen.view(None).undo.is_some());
        screen.update(Event::UndoExpired { token: 3 });
        assert!(screen.view(None).undo.is_none());
    }

    #[test]
    fn a_running_chat_cannot_be_deleted_and_offline_writes_are_refused() {
        let mut screen = screen();
        let busy = item("busy", NOW - HOUR, false, true);
        let id = busy.chat.id;
        load(&mut screen, vec![busy], None);
        assert_eq!(screen.update(Event::DeleteTapped { chat_id: id }), []);
        let view = screen.view(None);
        assert_eq!(
            view.banner.as_deref(),
            Some("Stop the thread before deleting it")
        );
        assert!(!view.sections[0].rows[0].can_delete);

        screen.set_online(false);
        let view = screen.view(None);
        assert!(view.stale && !view.can_write);
        assert_eq!(view.write_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(
            screen.update(Event::PinTapped {
                chat_id: id,
                pinned: true
            }),
            []
        );
        assert_eq!(
            screen.update(Event::RenameTapped {
                chat_id: id,
                title: "x".to_owned()
            }),
            []
        );
        assert_eq!(view.row_count, 1, "the last state stays on screen");
    }

    #[test]
    fn rename_and_pin_send_effects_and_pinning_moves_the_row() {
        let mut screen = screen();
        let old = item("old", NOW - 5 * HOUR, false, true);
        let id = old.chat.id;
        load(
            &mut screen,
            vec![item("new", NOW - HOUR, false, false), old.clone()],
            None,
        );
        assert_eq!(
            screen.update(Event::RenameTapped {
                chat_id: id,
                title: "  Better  ".to_owned()
            }),
            [Effect::RenameChat {
                chat_id: id,
                title: "Better".to_owned()
            }]
        );
        assert_eq!(
            screen.update(Event::RenameTapped {
                chat_id: id,
                title: "   ".to_owned()
            }),
            []
        );
        let mut pinned = old.chat;
        pinned.pinned = true;
        pinned.title = "Better".to_owned();
        screen.update(Event::Updated { chat: pinned });
        let view = screen.view(None);
        assert_eq!(view.sections[0].kind, ChatSectionKind::Pinned);
        assert_eq!(view.sections[0].rows[0].title, "Better");
        assert!(view.sections[0].rows[0].running, "the running flag is kept");
    }

    fn forkable(screen: &mut ChatListScreen) {
        screen.set_capabilities(&[DriverCapabilities {
            id: "claude".to_owned(),
            name: "Claude".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: true,
            permission_prompts: false,
            native_compact: true,
            allowed_commands: false,
        }]);
    }

    fn started(title: &str, updated: i64) -> ChatListItem {
        let mut item = item(title, updated, false, false);
        item.chat.resume_session_id = Some("session".to_owned());
        item
    }

    fn ids(view: &ChatRowView) -> Vec<(RowAction, &str, bool)> {
        view.actions
            .iter()
            .map(|a| (a.id, a.shortcut.as_str(), a.enabled))
            .collect()
    }

    #[test]
    fn the_menu_is_claudes_order_and_flips_with_the_row() {
        let mut screen = screen();
        forkable(&mut screen);
        let mut unread = started("unread", NOW - HOUR);
        unread.chat.unread = true;
        let mut pinned = item("pinned", NOW - 2 * HOUR, true, true);
        pinned.chat.resume_session_id = Some("s".to_owned());
        load(
            &mut screen,
            vec![pinned, unread, item("fresh", NOW - 3 * HOUR, false, false)],
            None,
        );
        let view = screen.view(None);
        let rows: Vec<&ChatRowView> = view.sections.iter().flat_map(|s| &s.rows).collect();
        // Pinned and running: Unpin, no Delete.
        assert_eq!(
            ids(rows[0]),
            [
                (RowAction::Unpin, "P", true),
                (RowAction::MarkUnread, "U", true),
                (RowAction::Rename, "R", true),
                (RowAction::Fork, "F", true),
                (RowAction::Archive, "A", true),
                (RowAction::Delete, "D", false),
            ]
        );
        assert_eq!(rows[0].actions[5].label, "Delete");
        assert!(rows[0].actions[5].destructive && !rows[0].actions[0].destructive);
        // Unread flips the label and the id.
        assert!(rows[1].unread);
        assert_eq!(rows[1].actions[1].id, RowAction::MarkRead);
        assert_eq!(rows[1].actions[1].label, "Mark as read");
        assert_eq!(rows[1].actions[0].id, RowAction::Pin);
        // No session yet: Fork is there but disabled.
        assert_eq!(rows[2].actions[3].id, RowAction::Fork);
        assert!(!rows[2].actions[3].enabled);
        // Offline disables everything.
        screen.set_online(false);
        let view = screen.view(None);
        assert!(view.sections[0].rows[0].actions.iter().all(|a| !a.enabled));
    }

    #[test]
    fn fork_needs_a_driver_that_can_and_a_session() {
        let mut screen = screen();
        let chat = started("a", NOW - HOUR);
        let id = chat.chat.id;
        load(&mut screen, vec![chat], None);
        // Capabilities not loaded: disabled, and the shortcut does nothing.
        assert!(!screen.view(None).sections[0].rows[0].actions[3].enabled);
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'f',
                selected: Some(id)
            }),
            []
        );
        forkable(&mut screen);
        assert!(screen.view(None).sections[0].rows[0].actions[3].enabled);
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'F',
                selected: Some(id)
            }),
            [Effect::ForkChat { chat_id: id }]
        );
        // The fork lands in the list.
        let mut fork = chat_of("Fork of a", NOW);
        fork.forked_from_chat_id = Some(id);
        screen.update(Event::Forked { chat: fork });
        assert_eq!(screen.view(None).row_count, 2);
    }

    fn chat_of(title: &str, updated: i64) -> Chat {
        chat(title, updated, false)
    }

    #[test]
    fn archive_removes_the_row_and_undo_unarchives() {
        let mut screen = screen();
        let target = item("keep me", NOW - HOUR, false, false);
        let id = target.chat.id;
        load(
            &mut screen,
            vec![target.clone(), item("other", NOW - 2 * HOUR, false, false)],
            None,
        );
        assert_eq!(
            screen.update(Event::ArchiveTapped { chat_id: id }),
            [Effect::ArchiveChat { chat_id: id }]
        );
        let mut archived = target.chat.clone();
        archived.archived_at = Some(UnixMillis(NOW));
        let effects = screen.update(Event::Archived {
            chat: archived.clone(),
        });
        assert_eq!(
            effects,
            [Effect::ExpireUndo {
                token: 1,
                delay: UNDO_WINDOW
            }]
        );
        let view = screen.view(None);
        assert_eq!(view.row_count, 1);
        assert_eq!(view.undo.expect("undo").message, "Archived “keep me”");
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::UnarchiveChat { chat_id: id }]
        );
        screen.update(Event::Unarchived {
            chat: target.chat.clone(),
        });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2, "back in the list");
        assert!(
            view.undo.is_none(),
            "the undo's own result is not a new toast"
        );
    }

    #[test]
    fn the_archived_view_lists_archived_chats_with_unarchive_and_no_pin() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![item("live", NOW - HOUR, false, false)],
            None,
        );
        screen.update(Event::Subscribed {
            generation: screen.sub_generation,
        });
        let effects = screen.update(Event::ArchivedToggled);
        assert_eq!(
            effects,
            [
                Effect::SubscribeChatList {
                    generation: screen.sub_generation,
                    delay: Duration::ZERO,
                    archived: true
                },
                Effect::LoadChats {
                    after: None,
                    generation: screen.generation,
                    archived: true
                }
            ]
        );
        let view = screen.view(None);
        assert!(view.archived && view.row_count == 0 && view.loading);

        let mut old = item("old", NOW - 10 * HOUR, true, false);
        old.chat.archived_at = Some(UnixMillis(NOW));
        let mut newer = item("newer", NOW - 2 * HOUR, false, false);
        newer.chat.archived_at = Some(UnixMillis(NOW));
        let cursor = Cursor::for_chat(false, newer.chat.updated_at, newer.chat.id);
        screen.update(Event::Loaded {
            generation: screen.generation,
            more: false,
            page: Page {
                items: vec![old.clone(), newer.clone()],
                next: Some(cursor.clone()),
            },
        });
        let view = screen.view(None);
        // Pin is ignored: newest first, and no Pinned section.
        let order: Vec<&str> = view
            .sections
            .iter()
            .flat_map(|s| s.rows.iter().map(|r| r.title.as_str()))
            .collect();
        assert_eq!(order, ["newer", "old"]);
        assert!(
            view.sections
                .iter()
                .all(|s| s.kind != ChatSectionKind::Pinned)
        );
        let row = &view.sections[0].rows[0];
        assert_eq!(
            ids(row),
            [
                (RowAction::MarkUnread, "U", true),
                (RowAction::Rename, "R", true),
                (RowAction::Fork, "F", false),
                (RowAction::Unarchive, "A", true),
                (RowAction::Delete, "D", true),
            ]
        );
        // Keyset paging asks for the archived page.
        assert_eq!(
            screen.update(Event::LoadMore),
            [Effect::LoadChats {
                after: Some(cursor),
                generation: screen.generation,
                archived: true
            }]
        );

        // Unarchive removes it, with an undo that archives again; the live list ignores
        // archived items from the stream and vice versa.
        let sub = screen.sub_generation;
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'a',
                selected: Some(newer.chat.id)
            }),
            [Effect::UnarchiveChat {
                chat_id: newer.chat.id
            }]
        );
        let mut back = newer.chat.clone();
        back.archived_at = None;
        screen.update(Event::Unarchived { chat: back.clone() });
        let view = screen.view(None);
        assert_eq!(view.row_count, 1);
        assert_eq!(view.undo.expect("undo").message, "Unarchived “newer”");
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::ArchiveChat {
                chat_id: newer.chat.id
            }]
        );
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                chat: item("live", NOW, false, false).chat,
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert_eq!(
            screen.view(None).row_count,
            1,
            "an unarchived chat is not in this view"
        );
        let mut arch = back;
        arch.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                chat: arch,
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert_eq!(
            screen.view(None).row_count,
            2,
            "an archived chat arrives from the stream"
        );

        // Delete in the archived view uses the same undo; toggling back reloads the list.
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'd',
                selected: Some(old.chat.id)
            }),
            [Effect::DeleteChat {
                chat_id: old.chat.id
            }]
        );
        let effects = screen.update(Event::ArchivedToggled);
        assert!(matches!(
            effects[0],
            Effect::SubscribeChatList {
                archived: false,
                ..
            }
        ));
        assert!(!screen.view(None).archived);
    }

    #[test]
    fn the_stream_moves_a_chat_between_the_views() {
        let mut screen = screen();
        let a = item("a", NOW - HOUR, false, false);
        load(&mut screen, vec![a.clone()], None);
        let sub = screen.sub_generation;
        let mut gone = a.clone();
        gone.chat.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: gone,
        });
        assert_eq!(screen.view(None).row_count, 0);
        screen.update(Event::Changed {
            generation: sub,
            item: a,
        });
        assert_eq!(screen.view(None).row_count, 1);
    }

    #[test]
    fn mark_unread_and_read_send_effects_and_update_the_row() {
        let mut screen = screen();
        let chat = item("a", NOW - HOUR, false, false);
        let id = chat.chat.id;
        load(&mut screen, vec![chat.clone()], None);
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::MarkUnread
            }),
            [Effect::MarkChatUnread { chat_id: id }]
        );
        let mut unread = chat.chat.clone();
        unread.unread = true;
        screen.update(Event::Updated {
            chat: unread.clone(),
        });
        assert!(screen.view(None).sections[0].rows[0].unread);
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'u',
                selected: Some(id)
            }),
            [Effect::MarkChatRead { chat_id: id }]
        );
        screen.update(Event::Updated { chat: chat.chat });
        assert!(!screen.view(None).sections[0].rows[0].unread);
        // An action the menu does not offer does nothing.
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::MarkRead
            }),
            []
        );
    }

    #[test]
    fn opening_an_unread_chat_reads_it_and_a_settled_turn_on_it_reads_again() {
        let mut screen = screen();
        let mut chat = item("a", NOW - HOUR, false, false);
        chat.chat.unread = true;
        let id = chat.chat.id;
        load(&mut screen, vec![chat.clone()], None);
        assert_eq!(
            screen.set_open_chat(Some(id)),
            [Effect::MarkChatRead { chat_id: id }]
        );
        assert_eq!(screen.set_open_chat(Some(id)), [], "nothing new");

        // A turn runs and settles: the item comes back unread; read it again.
        let sub = screen.sub_generation;
        let mut read = chat.clone();
        read.chat.unread = false;
        read.running = true;
        assert_eq!(
            screen.update(Event::Changed {
                generation: sub,
                item: read.clone()
            }),
            []
        );
        read.running = false;
        read.chat.unread = true;
        assert_eq!(
            screen.update(Event::Changed {
                generation: sub,
                item: read
            }),
            [Effect::MarkChatRead { chat_id: id }]
        );

        // Another chat settling unread is left alone.
        let other = item("b", NOW - 2 * HOUR, false, false);
        let mut unread_other = other.clone();
        unread_other.chat.unread = true;
        screen.update(Event::Changed {
            generation: sub,
            item: other,
        });
        assert_eq!(
            screen.update(Event::Changed {
                generation: sub,
                item: unread_other
            }),
            []
        );

        // Marking the open chat unread by hand sticks until the user looks away or a turn runs.
        assert_eq!(
            screen.update(Event::MarkUnreadTapped { chat_id: id }),
            [Effect::MarkChatUnread { chat_id: id }]
        );
        let mut by_hand = chat.chat.clone();
        by_hand.unread = true;
        assert_eq!(screen.update(Event::Updated { chat: by_hand }), []);
        assert_eq!(screen.set_open_chat(None), []);
        assert_eq!(
            screen.set_open_chat(Some(id)),
            [Effect::MarkChatRead { chat_id: id }]
        );
    }

    #[test]
    fn shortcuts_act_on_the_selected_row_and_respect_rename_and_enabled() {
        let mut screen = screen();
        let chat = item("a", NOW - HOUR, false, true);
        let id = chat.chat.id;
        load(&mut screen, vec![chat], None);
        let press = |screen: &mut ChatListScreen, key: char, selected: Option<ChatId>| {
            screen.update(Event::ShortcutPressed { key, selected })
        };
        assert_eq!(press(&mut screen, 'p', None), [], "nothing selected");
        assert_eq!(
            press(&mut screen, 'P', Some(id)),
            [Effect::PinChat {
                chat_id: id,
                pinned: true
            }]
        );
        assert_eq!(
            press(&mut screen, 'a', Some(id)),
            [Effect::ArchiveChat { chat_id: id }],
            "archive is allowed while a turn runs"
        );
        assert_eq!(
            press(&mut screen, 'd', Some(id)),
            [],
            "running: delete is disabled"
        );
        assert_eq!(press(&mut screen, 'z', Some(id)), []);
        assert_eq!(
            press(&mut screen, 'u', Some(id)),
            [Effect::MarkChatUnread { chat_id: id }]
        );

        // R starts the rename; shortcuts are then ignored until it ends.
        assert_eq!(press(&mut screen, 'r', Some(id)), []);
        assert_eq!(screen.view(None).renaming_id, Some(id.to_string()));
        assert_eq!(press(&mut screen, 'a', Some(id)), []);
        screen.update(Event::RenameCancelled);
        assert_eq!(screen.view(None).renaming_id, None);
        assert_eq!(press(&mut screen, 'r', Some(id)), []);
        screen.update(Event::RenameTapped {
            chat_id: id,
            title: "x".to_owned(),
        });
        assert_eq!(screen.view(None).renaming_id, None, "saving ends it");
        assert_eq!(
            press(&mut screen, 'a', Some(id)),
            [Effect::ArchiveChat { chat_id: id }]
        );

        // D deletes with the undo toast, no confirm.
        let idle = item("b", NOW - 2 * HOUR, false, false);
        let idle_id = idle.chat.id;
        screen.update(Event::Changed {
            generation: screen.sub_generation,
            item: idle,
        });
        assert_eq!(
            press(&mut screen, 'D', Some(idle_id)),
            [Effect::DeleteChat { chat_id: idle_id }]
        );
        // Offline: nothing.
        screen.set_online(false);
        assert_eq!(press(&mut screen, 'd', Some(idle_id)), []);
    }
}
