//! Settling, reactivating, snoozing and waking while the daemon is away (plan 01a29436,
//! decision 13).
//!
//! Those four wait in the offline queue ([`crate::offline_queue`]), one per thread, the newest
//! winning. The row moves at once and is marked "Will sync": what a list shows for a waiting
//! thread is always the thread as the daemon last told it (the entry's `row`) with the action on
//! top, so a page or a live change that arrives while it waits never moves it back. Undo puts back
//! what the action replaced, with nothing sent.
//!
//! On reconnect the queue is sent before the list is read again ([`ChatListScreen::send_queue`],
//! then `refresh` waits for [`Event::QueueSent`]). What the daemon did not do is named in one
//! toast. A thread acted on again while its action is still waiting goes through the queue too,
//! online or not, so the two never race.

use ot_client::domain::{Chat, ChatBulkAction, ChatId, ChatListItem, UnixMillis};

use super::{ChatListScreen, Prior, UndoChat, UndoKind, bulk, is_settled};
use crate::effect::Effect;
use crate::offline_queue::{
    self, QueueChange, QueuedAction, RestAction, RestOutcome, SkipReason, skipped_toast,
};
use crate::snooze::is_snoozed;

/// The mark on a row whose action waits for the daemon.
const SYNC_LABEL: &str = "Will sync";

/// The waiting actions, kept on [`ChatListScreen`].
#[derive(Debug, Default)]
pub(super) struct Queue {
    entries: Vec<QueuedAction>,
    /// Bumped by every send asked for and every lost connection, so an older end is dropped.
    token: u64,
    sending: bool,
    /// The list is to be read once the queue is sent.
    refresh: bool,
    /// What the daemon did not do, until the queue is sent and a toast says so.
    skipped: Vec<(String, SkipReason)>,
}

impl Queue {
    fn of(&self, id: ChatId) -> Option<&QueuedAction> {
        self.entries.iter().find(|entry| entry.chat_id == id)
    }
}

/// The waiting form of a batch's action; none for one that needs the daemon.
pub(super) const fn rest_action(
    action: ChatBulkAction,
    until: Option<UnixMillis>,
) -> Option<RestAction> {
    match action {
        ChatBulkAction::Settle => Some(RestAction::Settle),
        ChatBulkAction::Unsettle => Some(RestAction::Reactivate),
        ChatBulkAction::Snooze => Some(RestAction::Snooze { until }),
        ChatBulkAction::Wake => Some(RestAction::Wake),
        ChatBulkAction::Archive
        | ChatBulkAction::SetGroup
        | ChatBulkAction::MarkRead
        | ChatBulkAction::Delete => None,
    }
}

const fn undo_kind(action: RestAction) -> UndoKind {
    match action {
        RestAction::Settle => UndoKind::Settle,
        RestAction::Reactivate => UndoKind::Unsettle,
        RestAction::Snooze { .. } => UndoKind::Snooze,
        RestAction::Wake => UndoKind::Wake,
    }
}

/// The newest of `chat`'s times: what the user had seen of it.
fn last_seen(chat: &Chat) -> i64 {
    [chat.settled_at, chat.snoozed_at, chat.woke_at]
        .into_iter()
        .flatten()
        .fold(chat.updated_at, Ord::max)
        .0
}

impl ChatListScreen {
    /// Take in what the queue held when the app started, after the offline cache.
    pub(crate) fn restore_queue(&mut self, entries: Vec<QueuedAction>) {
        self.queue.entries = entries;
        for entry in &mut self.queue.entries {
            entry.row = entry.row.take().map(super::at_rest);
        }
        self.place_waiting();
    }

    /// A chat that may not be listed (the open thread's), so it can be woken without the daemon.
    pub(crate) fn knows(&mut self, chat: &Chat) {
        if self.chat(chat.id).is_none() {
            self.resolved.insert(chat.id, chat.clone());
        }
    }

    /// Whether an action on the chat waits for the daemon.
    fn waits(&self, id: ChatId) -> bool {
        self.queue.of(id).is_some()
    }

    /// Whether settling, reactivating, snoozing or waking this chat goes through the queue.
    pub(super) fn queues(&self, id: ChatId) -> bool {
        !self.online || self.waits(id)
    }

    /// The mark of a row whose action waits.
    pub(super) fn sync_label(&self, id: ChatId) -> Option<String> {
        self.waits(id).then(|| SYNC_LABEL.to_owned())
    }

    /// `chat` as the lists show it: with the action that waits for it, if any, done.
    pub(crate) fn as_queued(&self, chat: &Chat) -> Chat {
        let mut chat = chat.clone();
        if let Some(entry) = self.queue.of(chat.id) {
            entry.action.apply(&mut chat, entry.at);
        }
        chat
    }

    /// The chats put to rest here that the daemon does not know of yet.
    pub(crate) fn resting(&self) -> Vec<ChatId> {
        self.queue
            .entries
            .iter()
            .filter(|entry| matches!(entry.action, RestAction::Settle | RestAction::Snooze { .. }))
            .map(|entry| entry.chat_id)
            .collect()
    }

    /// How many more chats are snoozed here than the daemon counts.
    pub(super) fn snoozed_ahead(&self) -> i64 {
        self.queue
            .entries
            .iter()
            .filter_map(|entry| entry.row.as_ref())
            .map(|row| {
                i64::from(is_snoozed(&self.as_queued(&row.chat))) - i64::from(is_snoozed(&row.chat))
            })
            .sum()
    }

    /// The rows the offline cache keeps: waiting actions are not in it, so a waiting thread is
    /// there as the daemon last told it.
    pub(super) fn rows_as_told(&self) -> Vec<ChatListItem> {
        let mut rows: Vec<ChatListItem> = self
            .rows
            .iter()
            .filter(|row| !self.waits(row.chat.id))
            .cloned()
            .collect();
        if self.queue.entries.is_empty() {
            return rows;
        }
        rows.extend(
            self.queue
                .entries
                .iter()
                .filter_map(|entry| entry.row.clone())
                .filter(|row| {
                    row.chat.archived_at.is_some() == self.archived
                        && row.chat.deleted_at.is_none()
                        && !is_settled(&row.chat)
                        && !is_snoozed(&row.chat)
                }),
        );
        let (archived, sort) = (self.archived, self.sort);
        rows.sort_by_key(|row| super::sort_key(row, archived, sort));
        rows
    }

    /// `item` came from the daemon. While an action waits for it, remember it as the daemon's and
    /// return it with the action done; `true` then.
    pub(super) fn told(&mut self, mut item: ChatListItem) -> (ChatListItem, bool) {
        let entry = self
            .queue
            .entries
            .iter_mut()
            .find(|entry| entry.chat_id == item.chat.id);
        let Some(entry) = entry else {
            return (item, false);
        };
        entry.row = Some(item.clone());
        entry.action.apply(&mut item.chat, entry.at);
        (item, true)
    }

    /// A page is about to replace rows: remember the waiting threads in it as the daemon's.
    pub(super) fn told_page(&mut self, items: &[ChatListItem]) {
        for entry in &mut self.queue.entries {
            if let Some(item) = items.iter().find(|item| item.chat.id == entry.chat_id) {
                entry.row = Some(item.clone());
            }
        }
    }

    /// Put every waiting thread where its action leaves it.
    pub(super) fn place_waiting(&mut self) {
        let waiting: Vec<ChatListItem> = self
            .queue
            .entries
            .iter()
            .filter_map(|entry| {
                let mut row = entry.row.clone()?;
                entry.action.apply(&mut row.chat, entry.at);
                Some(row)
            })
            .collect();
        for row in waiting {
            self.place(row, true);
        }
    }

    /// Queue `action` for `ids`, move their rows and offer the undo. In a batch, a thread already
    /// as asked is left out.
    pub(super) fn rest(&mut self, ids: &[ChatId], action: RestAction, batch: bool) -> Vec<Effect> {
        let now = self.clock.now_ms();
        let kind = undo_kind(action);
        let mut change = QueueChange::default();
        let mut chats = Vec::new();
        for &id in ids {
            let known = self.chat(id).cloned().or_else(|| {
                self.resolved.get(&id).map(|chat| ChatListItem {
                    chat: chat.clone(),
                    running: false,
                    attention: ot_client::domain::ChatAttention::Idle,
                    detail: ot_client::domain::ChatRowDetail::default(),
                })
            });
            let Some(known) = known else {
                continue;
            };
            let prior = Prior::of(&known.chat);
            if batch && bulk::was_already(kind, &prior) {
                continue;
            }
            let replaced = self.queue.of(id).cloned();
            let after = replaced.as_ref().map_or(i64::MIN, |entry| entry.at.0 + 1);
            let row = replaced
                .as_ref()
                .and_then(|entry| entry.row.clone())
                .unwrap_or(known);
            change.put.push(QueuedAction {
                chat_id: id,
                title: row.chat.title.clone(),
                action: action.for_base(&row.chat),
                at: UnixMillis(now.max(after).max(last_seen(&row.chat))),
                row: Some(row),
            });
            chats.push(UndoChat {
                chat_id: id,
                title: change.put[change.put.len() - 1].title.clone(),
                prior,
                queued: Some(replaced),
            });
        }
        if chats.is_empty() {
            return Vec::new();
        }
        self.error = None;
        self.change_queue(&change);
        let mut effects = vec![Effect::ChangeOfflineQueue(change)];
        effects.extend(self.show_undo(chats, kind, batch));
        effects.extend(self.send_queue());
        effects
    }

    fn change_queue(&mut self, change: &QueueChange) {
        let left: Vec<QueuedAction> = self
            .queue
            .entries
            .iter()
            .filter(|entry| change.removed.contains(&(entry.chat_id, entry.at)))
            .cloned()
            .collect();
        offline_queue::apply(&mut self.queue.entries, change);
        // One that was sent stays as the action left it.
        if change.reverted {
            for row in left.into_iter().filter_map(|entry| entry.row) {
                if !self.waits(row.chat.id) {
                    self.upsert(row);
                }
            }
        }
        self.place_waiting();
    }

    /// The undo on offer is of actions that still wait: take those back, with nothing sent. What
    /// was sent since stays on the undo, for the daemon.
    pub(super) fn undo_waiting(&mut self) -> Vec<Effect> {
        // Being sent: whether it is done is not known yet.
        if self.queue.sending {
            return Vec::new();
        }
        let Some(undo) = &mut self.undo else {
            return Vec::new();
        };
        let mut change = QueueChange {
            reverted: true,
            ..QueueChange::default()
        };
        let entries = &self.queue.entries;
        undo.chats.retain_mut(|chat| {
            let Some(replaced) = chat.queued.take() else {
                return true;
            };
            if let Some(entry) = entries.iter().find(|e| e.chat_id == chat.chat_id) {
                change.removed.push((entry.chat_id, entry.at));
                change.put.extend(replaced);
            }
            false
        });
        if undo.chats.is_empty() {
            self.undo = None;
        }
        self.change_queue(&change);
        vec![Effect::ChangeOfflineQueue(change)]
    }

    /// Send what waits, unless that is happening or the daemon is away. Until
    /// [`super::Event::QueueSent`] the list is not read again.
    pub(crate) fn send_queue(&mut self) -> Vec<Effect> {
        if !self.online || self.queue.sending || self.queue.entries.is_empty() {
            return Vec::new();
        }
        self.queue.token += 1;
        self.queue.sending = true;
        vec![Effect::SendOfflineQueue {
            token: self.queue.token,
        }]
    }

    /// Whether the list's next read waits for the queue to be sent; it is then asked for after.
    pub(super) const fn refresh_waits(&mut self) -> bool {
        if self.queue.sending {
            self.queue.refresh = true;
        }
        self.queue.sending
    }

    /// The connection is gone, and the send with it.
    pub(super) const fn queue_offline(&mut self) {
        self.queue.token += 1;
        self.queue.sending = false;
        self.queue.refresh = false;
    }

    /// The daemon answered the action of `at` on a chat.
    pub(super) fn rest_sent(
        &mut self,
        id: ChatId,
        title: String,
        at: UnixMillis,
        outcome: RestOutcome,
    ) {
        let left = self
            .queue
            .entries
            .iter()
            .position(|entry| entry.chat_id == id && entry.at == at)
            .map(|index| self.queue.entries.remove(index));
        // A newer action on it still waits: the undo on offer is that one's.
        let newer = self.waits(id);
        match outcome {
            RestOutcome::Done(chat) => {
                if let Some(undo) = self.undo.as_mut().filter(|_| !newer) {
                    for chat in undo.chats.iter_mut().filter(|chat| chat.chat_id == id) {
                        chat.queued = None;
                    }
                }
                let (running, attention, detail) = self.state_of(id);
                self.upsert(ChatListItem {
                    chat: *chat,
                    running,
                    attention,
                    detail,
                });
            }
            RestOutcome::Skipped(reason) => {
                if !newer {
                    self.drop_undo_of(&[id]);
                }
                let gone = matches!(reason, SkipReason::Deleted | SkipReason::Archived);
                match left.and_then(|entry| entry.row) {
                    Some(row) if !gone && !newer => self.upsert(row),
                    _ if gone && !newer => self.remove(id),
                    _ => {}
                }
                self.queue.skipped.push((title, reason));
                // As it is now, not as it was last heard of.
                self.queue.refresh = true;
            }
        }
    }

    fn drop_undo_of(&mut self, ids: &[ChatId]) {
        if let Some(undo) = &mut self.undo {
            undo.chats.retain(|chat| !ids.contains(&chat.chat_id));
            if undo.chats.is_empty() {
                self.undo = None;
            }
        }
    }

    /// The queue was sent, or the connection was `lost` (the reconnect sends the rest).
    pub(super) fn queue_sent(&mut self, token: u64, lost: bool) -> Vec<Effect> {
        if token != self.queue.token || !self.queue.sending {
            return Vec::new();
        }
        self.queue.sending = false;
        if lost {
            return Vec::new();
        }
        // Queued as the last answer came in.
        let more = self.send_queue();
        if !more.is_empty() {
            return more;
        }
        let mut effects = Vec::new();
        let skipped = std::mem::take(&mut self.queue.skipped);
        if !skipped.is_empty() {
            effects.push(Effect::NewsToast(skipped_toast(&skipped)));
        }
        if std::mem::take(&mut self.queue.refresh) && (self.opened || self.watching) {
            effects.extend(self.refresh(std::time::Duration::ZERO));
        } else if self.state_counts.is_some() {
            effects.push(self.state_count_effect());
        }
        effects
    }

    /// Another window changed the queue, or sent from it.
    pub(super) fn queue_changed(&mut self, change: &QueueChange) -> Vec<Effect> {
        // The undo on offer here is of an action that is no longer the thread's last.
        let mut over: Vec<ChatId> = change.put.iter().map(|entry| entry.chat_id).collect();
        let left = change.removed.iter().map(|(id, _)| *id);
        if change.reverted {
            over.extend(left);
        } else if let Some(undo) = &mut self.undo {
            let left: Vec<ChatId> = left.collect();
            for chat in undo.chats.iter_mut() {
                if left.contains(&chat.chat_id) {
                    chat.queued = None;
                }
            }
        }
        self.drop_undo_of(&over);
        self.change_queue(change);
        self.send_queue()
    }
}

#[cfg(test)]
mod tests;
