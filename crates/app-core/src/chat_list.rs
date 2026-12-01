//! The chat sidebar (ADR-24): Pinned, Today, Previous 7 days and Older, a running badge, rename,
//! pin, delete with a short undo, keyset paging, and a live feed from `chat.subscribeList`.

use std::cmp::Reverse;
use std::time::Duration;

use ot_client::domain::{Chat, ChatId, ChatListItem};
use ot_client::{Cursor, Page};

use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// How long a deleted chat can be brought back.
pub const UNDO_WINDOW: Duration = Duration::from_secs(5);

/// How long before the sidebar resubscribes after its stream ended on its own.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

const DAY_MS: i64 = 86_400_000;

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

/// What can happen to the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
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
    /// The conversation open next to the list.
    pub selected: bool,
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
}

#[derive(Debug)]
struct Undo {
    chat_id: ChatId,
    title: String,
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
}

fn sort_key(item: &ChatListItem) -> (Reverse<bool>, Reverse<i64>, Reverse<ChatId>) {
    (
        Reverse(item.chat.pinned),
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

    /// The loaded chat with `id`, if any.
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
        let running = runs_now || self.chat(chat.id).is_some_and(|row| row.running);
        self.upsert(ChatListItem { chat, running });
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
            },
            Effect::LoadChats {
                after: None,
                generation: self.generation,
            },
        ]
    }

    fn upsert(&mut self, item: ChatListItem) {
        let id = item.chat.id;
        if item.chat.deleted_at.is_some() {
            self.rows.retain(|row| row.chat.id != id);
            return;
        }
        if let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == id) {
            *row = item;
        } else {
            // Past the last loaded page: the next page brings it in its place.
            let beyond = self.next.is_some()
                && self
                    .rows
                    .last()
                    .is_some_and(|last| sort_key(&item) > sort_key(last));
            if beyond {
                return;
            }
            self.rows.push(item);
        }
        self.rows.sort_by_key(sort_key);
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
            Event::LoadMore => match &self.next {
                Some(after) if self.online && !self.loading && !self.loading_more => {
                    self.loading_more = true;
                    vec![Effect::LoadChats {
                        after: Some(after.clone()),
                        generation: self.generation,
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
                self.rows.sort_by_key(sort_key);
                Vec::new()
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
                if generation == self.sub_generation {
                    self.upsert(item);
                }
                Vec::new()
            }
            Event::StreamEnded { generation } => {
                if generation == self.sub_generation && self.online && self.opened {
                    self.refresh(RESUBSCRIBE_DELAY)
                } else {
                    Vec::new()
                }
            }
            Event::RenameTapped { chat_id, title } => {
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
                    self.error = Some("Stop the chat before deleting it".to_owned());
                    return Vec::new();
                }
                vec![Effect::DeleteChat { chat_id }]
            }
            Event::UndoTapped => match &mut self.undo {
                Some(undo) if self.online && !undo.restoring => {
                    undo.restoring = true;
                    vec![Effect::RestoreChat {
                        chat_id: undo.chat_id,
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
                let running = self.chat(chat.id).is_some_and(|row| row.running);
                self.upsert(ChatListItem { chat, running });
                Vec::new()
            }
            Event::Deleted { chat } => {
                self.error = None;
                self.remove(chat.id);
                self.undo_token += 1;
                self.undo = Some(Undo {
                    chat_id: chat.id,
                    title: chat.title,
                    token: self.undo_token,
                    restoring: false,
                    started_ms: self.clock.now_ms(),
                });
                vec![Effect::ExpireUndo {
                    token: self.undo_token,
                    delay: UNDO_WINDOW,
                }]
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
                });
                Vec::new()
            }
            Event::ActionFailed { message } => {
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
        if item.chat.pinned {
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
                    "New chat".to_owned()
                } else {
                    item.chat.title.clone()
                },
                pinned: item.chat.pinned,
                running: item.running,
                updated_at_ms: item.chat.updated_at.0,
                selected: selected == Some(item.chat.id),
                can_rename: self.online,
                can_pin: self.online,
                can_delete: self.online && !item.running,
                delete_disabled_reason: if !self.online {
                    Some(OFFLINE_REASON.to_owned())
                } else if item.running {
                    Some("Stop the chat before deleting it".to_owned())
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
            UndoView {
                chat_id: undo.chat_id.to_string(),
                message: format!("Deleted “{}”", undo.title),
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
                if self.loaded {
                    "No chats yet. Start one with New chat.".to_owned()
                } else if self.online {
                    "Loading chats…".to_owned()
                } else {
                    "Connect to the daemon to see your chats.".to_owned()
                }
            }),
            banner: self.error.clone(),
            banner_tone: Tone::Danger,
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
            deleted_at: None,
            created_at: UnixMillis(updated),
            updated_at: UnixMillis(updated),
        }
    }

    fn item(title: &str, updated: i64, pinned: bool, running: bool) -> ChatListItem {
        ChatListItem {
            chat: chat(title, updated, pinned),
            running,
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
                    delay: RESUBSCRIBE_DELAY
                },
                Effect::LoadChats {
                    after: None,
                    generation: screen.generation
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
                generation: screen.generation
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
            Some("Stop the chat before deleting it")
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
}
