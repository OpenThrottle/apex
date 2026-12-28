//! What the user did to threads while the daemon was away (plan 01a29436, decision 13, which
//! extends ADR-16 for these four actions only): settle, reactivate, snooze and wake wait here and
//! are sent on reconnect. Every other write stays disabled offline.
//!
//! The queue holds one entry per thread, the newest winning, in the order the user acted. It is
//! kept in a file of its own beside the offline cache, so a restart or a new cache version does
//! not lose it, and apart for each daemon, so an action never reaches another one. The file is
//! changed by applying a [`QueueChange`] to what it holds, so two windows never undo each other's.
//!
//! The thread list owns the queue's behaviour (`chat_list/offline.rs`); this file holds the data,
//! the file and how the outcome of a sync reads.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use ot_client::domain::{Chat, ChatId, ChatListItem, ChatSettledBy, UnixMillis};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::app::Event;
use crate::chat_list;
use crate::client::{AppClient, ClientFailure, FailureKind};
use crate::effects::Out;
use crate::toasts::Toast;
use crate::window_group::WindowEvent;

/// The queue's file inside the cache directory.
pub const FILE: &str = "offline-queue.json";

/// Bump only when an older entry would be misread: an unknown version holds no queue.
pub const VERSION: u32 = 1;

/// An action that can wait for the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RestAction {
    Settle,
    Reactivate,
    /// Until an absolute time, or with none until something wakes it.
    Snooze {
        until: Option<UnixMillis>,
    },
    Wake,
}

impl RestAction {
    /// `chat` as it will be once the daemon has done this, asked for at `at`. An archived or
    /// deleted chat stays as it is, and applying it twice changes nothing more.
    pub(crate) fn apply(self, chat: &mut Chat, at: UnixMillis) {
        if chat.archived_at.is_some() || chat.deleted_at.is_some() {
            return;
        }
        match self {
            Self::Settle => {
                if chat.settled_at.is_none() {
                    chat.settled_at = Some(at);
                    chat.settled_by = Some(ChatSettledBy::User);
                }
                chat.pinned = false;
            }
            Self::Snooze { until } => {
                chat.snoozed_at = chat.snoozed_at.or(Some(at));
                chat.snoozed_until = until;
            }
            Self::Reactivate | Self::Wake => {}
        }
        if !matches!(self, Self::Settle | Self::Wake) {
            chat.settled_at = None;
            chat.settled_by = None;
        }
        if !matches!(self, Self::Snooze { .. } | Self::Reactivate) {
            chat.snoozed_at = None;
            chat.snoozed_until = None;
        }
    }

    /// Whether `chat` already is as this leaves it.
    pub(crate) fn holds(self, chat: &Chat) -> bool {
        let mut after = chat.clone();
        self.apply(&mut after, UnixMillis(0));
        after == *chat
    }

    /// What to ask for so that this brings back a chat that is `base` on the daemon: there,
    /// reactivating a snoozed chat or waking a settled one does nothing.
    pub(crate) fn for_base(self, base: &Chat) -> Self {
        match self {
            Self::Reactivate | Self::Wake if base.settled_at.is_some() => Self::Reactivate,
            Self::Reactivate | Self::Wake if base.snoozed_at.is_some() => Self::Wake,
            other => other,
        }
    }

    /// Whether its wake time has come, so there is nothing left to ask for.
    #[must_use]
    pub fn has_passed(self, now_ms: i64) -> bool {
        matches!(self, Self::Snooze { until: Some(until) } if until.0 <= now_ms)
    }
}

/// One action waiting for the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedAction {
    pub chat_id: ChatId,
    /// The thread's title, to name it by when the action is skipped.
    pub title: String,
    pub action: RestAction,
    /// When the user did it: the daemon leaves a thread alone that was active after this.
    pub at: UnixMillis,
    /// The thread as it was before, so a restart without the daemon still lists it. Dropped, not
    /// the action with it, when a newer app reads a shape it no longer knows.
    #[serde(default, deserialize_with = "row_if_known")]
    pub row: Option<ChatListItem>,
}

fn row_if_known<'de, D: Deserializer<'de>>(from: D) -> Result<Option<ChatListItem>, D::Error> {
    let value = Option::<Value>::deserialize(from)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// A change to the queue: what left it, then what joined it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueChange {
    /// Entries that left, by thread and the time of the action: a newer one for the same thread
    /// stays.
    pub removed: Vec<(ChatId, UnixMillis)>,
    /// Entries that joined, each replacing the one its thread had.
    pub put: Vec<QueuedAction>,
    /// An entry that changed while it waited, with the time it had: gone or replaced since, it
    /// stays so.
    pub bumped: Option<(UnixMillis, Box<QueuedAction>)>,
    /// What left was not done (undone by the user, or skipped): those threads are as they were.
    pub reverted: bool,
}

/// Apply `change` to `entries`, which stay in the order the user acted.
pub fn apply(entries: &mut Vec<QueuedAction>, change: &QueueChange) {
    entries.retain(|entry| !change.removed.contains(&(entry.chat_id, entry.at)));
    for new in &change.put {
        entries.retain(|entry| entry.chat_id != new.chat_id);
        entries.push(new.clone());
    }
    if let Some((at, new)) = &change.bumped
        && let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.chat_id == new.chat_id && entry.at == *at)
    {
        entry.clone_from(&**new);
    }
    entries.sort_by_key(|entry| entry.at);
}

/// The file: each daemon's entries by its key. Entries stay raw until used, so one that cannot be
/// read never costs the others.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    daemons: BTreeMap<String, Vec<Value>>,
}

fn read(dir: &Path) -> Stored {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
        .filter(|stored| stored.version == VERSION)
        .unwrap_or_default()
}

fn entries_of(stored: &Stored, daemon: &str) -> Vec<QueuedAction> {
    stored
        .daemons
        .get(daemon)
        .into_iter()
        .flatten()
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect()
}

/// What waits in `dir` for `daemon` (`AppConfig::daemon_key`).
#[must_use]
pub fn load(dir: &Path, daemon: &str) -> Vec<QueuedAction> {
    entries_of(&read(dir), daemon)
}

/// Apply `change` to what `dir` keeps for `daemon`, atomically: a crash leaves the old file. The
/// app's windows take turns.
pub fn save(dir: &Path, daemon: &str, change: &QueueChange) -> io::Result<()> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut stored = read(dir);
    let mut entries = entries_of(&stored, daemon);
    apply(&mut entries, change);
    let raw = entries
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)?;
    stored.version = VERSION;
    if raw.is_empty() {
        stored.daemons.remove(daemon);
    } else {
        stored.daemons.insert(daemon.to_owned(), raw);
    }
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(
        &temp,
        serde_json::to_vec(&stored).map_err(io::Error::other)?,
    )?;
    std::fs::rename(&temp, dir.join(FILE))
}

/// One daemon's queue, shared by the drivers of the app's windows: a change made in one window is
/// kept in the file and told to the others, and only one window sends at a time.
#[derive(Debug)]
pub(crate) struct Outbox {
    /// Where the file is; none keeps the queue for this session only.
    dir: Option<PathBuf>,
    daemon: String,
    held: Mutex<Held>,
    sending: tokio::sync::Mutex<()>,
}

#[derive(Debug, Default)]
struct Held {
    entries: Vec<QueuedAction>,
    /// The windows' drivers, by the window's key.
    windows: Vec<(u64, UnboundedSender<Event>)>,
}

impl Outbox {
    /// The queue for `daemon`, as the file has it.
    pub(crate) fn open(dir: Option<PathBuf>, daemon: &str) -> Self {
        let entries = dir
            .as_deref()
            .map(|dir| load(dir, daemon))
            .unwrap_or_default();
        Self {
            dir,
            daemon: daemon.to_owned(),
            held: Mutex::new(Held {
                entries,
                windows: Vec::new(),
            }),
            sending: tokio::sync::Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tell `window`'s driver every change another window makes from now on, and return what
    /// waits.
    pub(crate) fn join(&self, window: u64, events: UnboundedSender<Event>) -> Vec<QueuedAction> {
        let mut held = self.held();
        held.windows.retain(|(key, _)| *key != window);
        held.windows.push((window, events));
        held.entries.clone()
    }

    /// `window` changed the queue. Written before it returns, so quitting right after loses
    /// nothing; the file is small.
    pub(crate) fn change(&self, window: u64, change: &QueueChange) {
        self.change_held(&mut self.held(), Some(window), change);
    }

    fn change_held(&self, held: &mut Held, from: Option<u64>, change: &QueueChange) {
        apply(&mut held.entries, change);
        if let Some(dir) = &self.dir
            && let Err(error) = save(dir, &self.daemon, change)
        {
            tracing::warn!(%error, "the offline queue could not be written");
        }
        held.windows.retain(|(window, events)| {
            Some(*window) == from
                || events
                    .send(Event::Window(WindowEvent::OfflineQueue(change.clone())))
                    .is_ok()
        });
    }

    fn next(&self) -> Option<QueuedAction> {
        self.held().entries.first().cloned()
    }

    /// `entry` was sent, or dropped. A newer action on its thread made meanwhile now starts from
    /// what this one left, so our own change is not taken for someone else's.
    fn answered(&self, window: u64, entry: &QueuedAction, outcome: &RestOutcome) {
        let mut held = self.held();
        let left = QueueChange {
            removed: vec![(entry.chat_id, entry.at)],
            reverted: matches!(outcome, RestOutcome::Skipped(_)),
            ..QueueChange::default()
        };
        self.change_held(&mut held, Some(window), &left);
        let newer = held
            .entries
            .iter()
            .find(|newer| newer.chat_id == entry.chat_id)
            .cloned();
        if let (Some(mut newer), RestOutcome::Done(chat)) = (newer, outcome) {
            let was = newer.at;
            newer.at = [chat.settled_at, chat.snoozed_at, Some(UnixMillis::now())]
                .into_iter()
                .flatten()
                .fold(newer.at, Ord::max);
            newer.action = newer.action.for_base(chat);
            if let Some(row) = &mut newer.row {
                row.chat = (**chat).clone();
            }
            let bump = QueueChange {
                bumped: Some((was, Box::new(newer))),
                ..QueueChange::default()
            };
            self.change_held(&mut held, None, &bump);
        }
    }
}

/// Send what waits, one action at a time in the order the user acted, until nothing does or the
/// connection is lost; then say so (`chat_list::Event::QueueSent`). An action whose answer was
/// lost is sent again next time: the daemon answers a repeat without doing it twice.
pub(crate) async fn send<C: AppClient>(
    client: &C,
    outbox: &Outbox,
    window: u64,
    out: &Out,
    token: u64,
) {
    let _sending = outbox.sending.lock().await;
    let mut lost = false;
    while let Some(entry) = outbox.next() {
        let outcome = if entry.action.has_passed(UnixMillis::now().0) {
            RestOutcome::Skipped(SkipReason::Passed)
        } else {
            let (id, since) = (entry.chat_id, Some(entry.at));
            let answer = match entry.action {
                RestAction::Settle => client.chat_settle(id, since).await,
                RestAction::Reactivate => client.chat_unsettle(id, since).await,
                RestAction::Snooze { until } => client.chat_snooze(id, until, since).await,
                RestAction::Wake => client.chat_wake(id, since).await,
            };
            match answer {
                Ok(chat) => RestOutcome::Done(Box::new(chat)),
                Err(failure) if failure.is_unanswered() => {
                    out.unanswered(&failure);
                    lost = true;
                    break;
                }
                Err(failure) => RestOutcome::Skipped(skip_reason(&entry, failure)),
            }
        };
        outbox.answered(window, &entry, &outcome);
        out.send(Event::ChatList(chat_list::Event::RestSent {
            chat_id: entry.chat_id,
            title: entry.title,
            at: entry.at,
            outcome,
        }));
    }
    out.send(Event::ChatList(chat_list::Event::QueueSent { token, lost }));
}

fn skip_reason(entry: &QueuedAction, failure: ClientFailure) -> SkipReason {
    match (failure.kind, failure.conflict.as_deref()) {
        (_, Some(ot_client::Conflict::ChatActiveSince { .. })) => SkipReason::MovedOn,
        (FailureKind::NotFound, _) => SkipReason::Deleted,
        // The two things the daemon finds wrong with these calls.
        (FailureKind::Invalid, _) if entry.action.has_passed(UnixMillis::now().0) => {
            SkipReason::Passed
        }
        (FailureKind::Invalid, _) => SkipReason::Archived,
        _ => SkipReason::Refused(failure.message),
    }
}

/// Why an action was not done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The thread had a turn or changed its resting state after the user acted.
    MovedOn,
    Deleted,
    Archived,
    /// The snooze's wake time has come.
    Passed,
    /// The daemon refused it for another reason.
    Refused(String),
}

/// What became of an action that was sent. One the connection lost has none: it stays queued.
#[derive(Clone, Debug, PartialEq)]
pub enum RestOutcome {
    Done(Box<Chat>),
    Skipped(SkipReason),
}

/// The one toast for everything a sync skipped, naming the threads.
pub(crate) fn skipped_toast(skipped: &[(String, SkipReason)]) -> Toast {
    let count = skipped.len();
    let title = if count == 1 {
        "1 offline change skipped".to_owned()
    } else {
        format!("{count} offline changes skipped")
    };
    let mut reasons: Vec<(&SkipReason, Vec<String>)> = Vec::new();
    for (title, reason) in skipped {
        let name = if title.trim().is_empty() {
            "“New thread”".to_owned()
        } else {
            format!("“{title}”")
        };
        match reasons.iter_mut().find(|(known, _)| *known == reason) {
            Some((_, names)) => names.push(name),
            None => reasons.push((reason, vec![name])),
        }
    }
    let body: Vec<String> = reasons
        .into_iter()
        .map(|(reason, names)| {
            let was = if names.len() == 1 { "was" } else { "were" };
            let names = names.join(", ");
            match reason {
                SkipReason::MovedOn => format!("{names} {was} active or changed since"),
                SkipReason::Deleted => format!("{names} {was} deleted"),
                SkipReason::Archived => format!("{names} {was} archived"),
                SkipReason::Passed => format!("{names}: the wake time has passed"),
                SkipReason::Refused(message) => format!("{names}: {message}"),
            }
        })
        .collect();
    Toast::warning(title).with_body(body.join(". "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_list::tests::item;

    fn dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ot-offline-queue-{}", uuid::Uuid::now_v7()))
    }

    fn entry(title: &str, action: RestAction, at: i64) -> QueuedAction {
        let row = item(title, 1, false, false);
        QueuedAction {
            chat_id: row.chat.id,
            title: title.to_owned(),
            action,
            at: UnixMillis(at),
            row: Some(row),
        }
    }

    fn put(entries: &[QueuedAction]) -> QueueChange {
        QueueChange {
            put: entries.to_vec(),
            ..QueueChange::default()
        }
    }

    #[test]
    fn each_daemon_keeps_its_own_queue() -> anyhow::Result<()> {
        let dir = dir();
        let (a, b) = (
            entry("a", RestAction::Settle, 1),
            entry("b", RestAction::Wake, 2),
        );
        save(&dir, "one", &put(std::slice::from_ref(&a)))?;
        save(&dir, "two", &put(std::slice::from_ref(&b)))?;
        assert_eq!(load(&dir, "one"), std::slice::from_ref(&a));
        assert_eq!(load(&dir, "two"), std::slice::from_ref(&b));
        save(
            &dir,
            "one",
            &QueueChange {
                removed: vec![(a.chat_id, a.at)],
                ..QueueChange::default()
            },
        )?;
        assert_eq!(load(&dir, "one"), []);
        assert_eq!(load(&dir, "two"), [b]);
        assert_eq!(load(&dir, "three"), []);
        Ok(())
    }

    #[test]
    fn the_newest_action_on_a_thread_wins_and_a_late_removal_leaves_it() {
        let first = entry("a", RestAction::Settle, 1);
        let other = entry("b", RestAction::Settle, 2);
        let newer = QueuedAction {
            action: RestAction::Reactivate,
            at: UnixMillis(3),
            ..first.clone()
        };
        let mut entries = Vec::new();
        apply(
            &mut entries,
            &put(&[first.clone(), other.clone(), newer.clone()]),
        );
        assert_eq!(entries, [other.clone(), newer.clone()]);
        // The older action's own removal, and a bump of it, come late.
        let late = QueueChange {
            removed: vec![(first.chat_id, first.at)],
            bumped: Some((first.at, Box::new(first.clone()))),
            ..QueueChange::default()
        };
        apply(&mut entries, &late);
        assert_eq!(entries, [other, newer]);
    }

    #[test]
    fn a_row_of_another_shape_and_an_unreadable_entry_cost_only_themselves() -> anyhow::Result<()> {
        let dir = dir();
        let kept = entry("a", RestAction::Snooze { until: None }, 1);
        save(&dir, "one", &put(std::slice::from_ref(&kept)))?;
        let path = dir.join(FILE);
        let mut file: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        let entries = file["daemons"]["one"].as_array_mut().expect("entries");
        entries[0]["row"] = serde_json::json!({"shape": "of another version"});
        entries.push(serde_json::json!({"junk": true}));
        std::fs::write(&path, serde_json::to_vec(&file)?)?;
        assert_eq!(load(&dir, "one"), [QueuedAction { row: None, ..kept }]);

        std::fs::write(&path, b"not json")?;
        assert_eq!(load(&dir, "one"), []);
        Ok(())
    }

    #[test]
    fn an_action_leaves_the_thread_in_one_resting_state() {
        let mut chat = item("a", 1, true, false).chat;
        let until = Some(UnixMillis(50));
        RestAction::Snooze { until }.apply(&mut chat, UnixMillis(9));
        assert_eq!(
            (chat.snoozed_at, chat.snoozed_until),
            (Some(UnixMillis(9)), until)
        );
        assert!(chat.pinned && RestAction::Snooze { until }.holds(&chat));
        RestAction::Settle.apply(&mut chat, UnixMillis(10));
        assert_eq!(
            (chat.settled_at, chat.snoozed_at),
            (Some(UnixMillis(10)), None)
        );
        assert!(!chat.pinned && RestAction::Settle.holds(&chat));
        RestAction::Reactivate.apply(&mut chat, UnixMillis(11));
        assert_eq!((chat.settled_at, chat.settled_by), (None, None));
    }

    #[test]
    fn the_toast_counts_and_names_what_was_skipped() {
        let skipped = [
            ("A".to_owned(), SkipReason::MovedOn),
            ("B".to_owned(), SkipReason::Deleted),
            ("C".to_owned(), SkipReason::MovedOn),
        ];
        assert_eq!(
            skipped_toast(&skipped),
            Toast::warning("3 offline changes skipped")
                .with_body("“A”, “C” were active or changed since. “B” was deleted")
        );
    }
}
