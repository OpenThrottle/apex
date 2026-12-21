//! Picking many threads in the list and acting on them at once (board 1 of the threads revamp).
//!
//! A row's box toggles it, shift-click picks every row between the last picked one and the clicked
//! one (across sections, in the order the list draws them; a collapsed section's rows are skipped),
//! alt-click toggles one more, and Esc clears. While anything is picked, the view's
//! [`ChatBulkView`] replaces the tab strip: the count, Archive, Settle, Snooze (and Wake, when
//! every picked row is snoozed), Move to group, Mark read, Delete (asked once for the whole selection) and "Select all N".
//!
//! Every action is one `chat.bulk` call. The daemon handles each chat as the one-chat method would
//! and answers with the chats changed and those it refused; the refused ones stay picked and the
//! banner names them with the reason, so a partly failed batch can be read and retried. Settle,
//! Reactivate, Snooze, Wake and Archive offer one undo for every chat that changed: it puts each
//! back as it was ([`ChatRestore`]) and leaves the refused ones alone. A range dragged over the
//! rows ([`super::range`]) sends the same call and gets the same undo.

use std::collections::{HashMap, HashSet};

use ot_client::domain::{
    ChatBulkAction, ChatBulkResult, ChatGroupId, ChatId, ChatListItem, UnixMillis,
};

use super::{
    ChatListScreen, ChatListView, ChatSectionView, Event, GroupTargetKind, GroupTargetView, Prior,
    Undo, UndoChat, UndoKind, offline,
};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::snooze::{self, SnoozePresetView, is_snoozed};
use crate::toasts::Toast;

/// How a click on a row's box picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickMode {
    /// A plain click on the box, or alt-click on the row: pick or unpick this one row.
    Toggle,
    /// Shift-click: pick every row from the last picked one to this one.
    Range,
}

/// A bulk bar button that acts at once (Move to group has its own event; Delete asks first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BulkAction {
    Archive,
    Settle,
    /// Wake the picked threads (offered while every one of them is snoozed).
    Wake,
    MarkRead,
    /// Opens the confirmation; nothing is deleted until [`Event::BulkDeleteConfirmed`].
    Delete,
}

/// What a group's menu does to every thread showing in the group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupBulkAction {
    MarkRead,
    Settle,
    /// Opens the confirmation; nothing is archived until [`Event::GroupArchiveConfirmed`].
    Archive,
}

/// A group menu's group-wide actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupActionsView {
    /// Which threads Mark all read, Settle all and Archive all mean.
    pub note: String,
    /// They work (online and nothing in flight).
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// The one question Delete asks for the whole selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatBulkConfirmView {
    /// "Delete 3 threads?"
    pub title: String,
    pub message: String,
    /// "Delete 3 threads"
    pub confirm_label: String,
}

/// The bar that takes the tab strip's place while anything is picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatBulkView {
    /// How many listed threads are picked.
    pub count: u32,
    /// "3 selected"
    pub label: String,
    /// "Select all 24", while some listed row is not picked.
    pub select_all_label: Option<String>,
    /// A batch is on its way to the daemon: the buttons wait.
    pub busy: bool,
    /// The buttons work (online and nothing in flight).
    pub can_act: bool,
    /// Settle, Snooze and Wake work: offline too, where they wait in the offline queue.
    pub can_rest: bool,
    /// Why the others do not, when they do not.
    pub disabled_reason: Option<String>,
    /// Archive, Settle and Move to group are offered (not in the archived view).
    pub can_archive: bool,
    pub can_settle: bool,
    pub can_move: bool,
    /// Snooze is offered, with [`Self::snooze_presets`] as its menu (`SnoozeInput::Choose` with no
    /// chat id).
    pub can_snooze: bool,
    pub snooze_presets: Vec<SnoozePresetView>,
    /// Wake is offered: every picked thread is snoozed.
    pub can_wake: bool,
    /// The Move to group menu: every group, then "Remove from group".
    pub group_targets: Vec<GroupTargetView>,
    /// Delete is asking.
    pub confirm_delete: Option<ChatBulkConfirmView>,
}

/// One call of an undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreStep {
    Unarchive,
    /// Pin, which reactivates a settled chat.
    Pin,
    Settle,
    Unsettle,
    Snooze(Option<UnixMillis>),
    Wake,
}

/// What puts one chat of a batch back as it was: its steps, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRestore {
    pub chat_id: ChatId,
    pub steps: Vec<RestoreStep>,
}

/// The batch on its way to the daemon.
#[derive(Debug)]
struct Sent {
    /// What each chat was when it was sent: live changes can reach the rows before the answer.
    before: HashMap<ChatId, Prior>,
    /// It is the bulk bar's: what was refused stays picked, and the rest is unpicked.
    picked: bool,
}

/// The selection's own state, kept on [`ChatListScreen`].
#[derive(Debug, Default)]
pub(super) struct Picks {
    picked: HashSet<ChatId>,
    /// The row a shift-click ranges from: the last one clicked.
    anchor: Option<ChatId>,
    sent: Option<Sent>,
    confirming: bool,
}

pub(super) fn threads(count: usize) -> String {
    if count == 1 {
        "1 thread".to_owned()
    } else {
        format!("{count} threads")
    }
}

const fn past(action: ChatBulkAction) -> &'static str {
    match action {
        ChatBulkAction::Archive => "archived",
        ChatBulkAction::Settle => "settled",
        ChatBulkAction::Unsettle => "reactivated",
        ChatBulkAction::Snooze => "snoozed",
        ChatBulkAction::Wake => "woken",
        ChatBulkAction::SetGroup => "moved",
        ChatBulkAction::MarkRead => "marked read",
        ChatBulkAction::Delete => "deleted",
    }
}

const fn verb(action: ChatBulkAction) -> &'static str {
    match action {
        ChatBulkAction::Archive => "archive",
        ChatBulkAction::Settle => "settle",
        ChatBulkAction::Unsettle => "reactivate",
        ChatBulkAction::Snooze => "snooze",
        ChatBulkAction::Wake => "wake",
        ChatBulkAction::SetGroup => "move",
        ChatBulkAction::MarkRead => "mark read",
        ChatBulkAction::Delete => "delete",
    }
}

/// The undo a batch offers; none for the others.
const fn undo_kind(action: ChatBulkAction) -> Option<UndoKind> {
    match action {
        ChatBulkAction::Archive => Some(UndoKind::Archive),
        ChatBulkAction::Settle => Some(UndoKind::Settle),
        ChatBulkAction::Unsettle => Some(UndoKind::Unsettle),
        ChatBulkAction::Snooze => Some(UndoKind::Snooze),
        ChatBulkAction::Wake => Some(UndoKind::Wake),
        ChatBulkAction::SetGroup | ChatBulkAction::MarkRead | ChatBulkAction::Delete => None,
    }
}

/// Whether the batch left a chat that was `prior` as it was: there is nothing to undo.
pub(super) const fn was_already(kind: UndoKind, prior: &Prior) -> bool {
    match kind {
        UndoKind::Settle => prior.settled,
        UndoKind::Unsettle => !prior.settled,
        UndoKind::Wake => prior.snoozed.is_none(),
        _ => false,
    }
}

/// The steps that undo `kind` on a chat that was `prior`, at `now`.
fn restore_steps(kind: UndoKind, prior: &Prior, now: i64) -> Vec<RestoreStep> {
    // A wake time that has passed since would be refused: the chat would be awake by now.
    let snooze = prior
        .snoozed
        .filter(|until| until.is_none_or(|until| until.0 > now))
        .map(RestoreStep::Snooze);
    match kind {
        UndoKind::Archive => {
            let after = if prior.settled {
                Some(RestoreStep::Settle)
            } else {
                snooze
            };
            [Some(RestoreStep::Unarchive), after]
                .into_iter()
                .flatten()
                .collect()
        }
        // Settling unpinned it; the pin alone reactivates it.
        UndoKind::Settle if prior.pinned => [Some(RestoreStep::Pin), snooze]
            .into_iter()
            .flatten()
            .collect(),
        UndoKind::Settle => vec![snooze.unwrap_or(RestoreStep::Unsettle)],
        UndoKind::Unsettle => vec![RestoreStep::Settle],
        UndoKind::Snooze if prior.settled => vec![RestoreStep::Settle],
        UndoKind::Snooze | UndoKind::Wake => vec![snooze.unwrap_or(RestoreStep::Wake)],
        // Unpins are never batched.
        UndoKind::Delete | UndoKind::Unarchive | UndoKind::Unpin => Vec::new(),
    }
}

/// The ids of the rows `sections` draws, in order. A collapsed section's rows count only when
/// `with_collapsed`.
fn listed(sections: &[ChatSectionView], with_collapsed: bool) -> Vec<ChatId> {
    let mut seen = HashSet::new();
    sections
        .iter()
        .filter(|section| with_collapsed || !section.collapsed)
        .flat_map(|section| &section.rows)
        .filter_map(|row| row.id.parse().ok())
        .filter(|id| seen.insert(*id))
        .collect()
}

impl ChatListScreen {
    /// Whether the row with `id` is picked, for its box.
    pub(super) fn is_picked(&self, id: ChatId) -> bool {
        self.picks.picked.contains(&id)
    }

    /// Forget the selection, as when the list shows something else.
    pub(super) fn clear_picks(&mut self) {
        self.group_confirm = None;
        self.picks.picked.clear();
        self.picks.anchor = None;
        self.picks.confirming = false;
    }

    /// The picked ids still listed, in the list's order.
    fn picked_listed(&self) -> Vec<ChatId> {
        listed(&self.view(None).sections, true)
            .into_iter()
            .filter(|id| self.picks.picked.contains(id))
            .collect()
    }

    pub(super) fn handle_bulk(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::PickTapped { chat_id, mode } => {
                self.picks.confirming = false;
                let order = listed(&self.view(None).sections, false);
                let range = match (mode, self.picks.anchor) {
                    (PickMode::Range, Some(anchor)) => {
                        let from = order.iter().position(|id| *id == anchor);
                        let to = order.iter().position(|id| *id == chat_id);
                        from.zip(to).map(|(a, b)| (a.min(b), a.max(b)))
                    }
                    _ => None,
                };
                if let Some((start, end)) = range {
                    self.picks.picked.extend(order[start..=end].iter().copied());
                } else if !self.picks.picked.remove(&chat_id) {
                    self.picks.picked.insert(chat_id);
                }
                self.picks.anchor = Some(chat_id);
                Vec::new()
            }
            Event::PickAll => {
                let order = listed(&self.view(None).sections, false);
                self.picks.picked.extend(order);
                Vec::new()
            }
            Event::PicksCleared => {
                self.clear_picks();
                Vec::new()
            }
            Event::BulkTapped(action) => match action {
                BulkAction::Delete => {
                    self.picks.confirming = !self.picked_listed().is_empty();
                    Vec::new()
                }
                BulkAction::Archive if !self.archived => {
                    self.send_bulk(ChatBulkAction::Archive, None)
                }
                BulkAction::Settle if !self.archived => {
                    self.send_bulk(ChatBulkAction::Settle, None)
                }
                BulkAction::Wake if !self.archived => self.send_bulk(ChatBulkAction::Wake, None),
                BulkAction::MarkRead => self.send_bulk(ChatBulkAction::MarkRead, None),
                BulkAction::Archive | BulkAction::Settle | BulkAction::Wake => Vec::new(),
            },
            Event::BulkMoveTapped { group_id } if !self.archived => {
                self.send_bulk(ChatBulkAction::SetGroup, group_id)
            }
            Event::BulkDeleteConfirmed if self.picks.confirming => {
                self.picks.confirming = false;
                self.send_bulk(ChatBulkAction::Delete, None)
            }
            Event::BulkDeleteCancelled => {
                self.picks.confirming = false;
                Vec::new()
            }
            Event::GroupActionTapped { group_id, action } => {
                if self.group(group_id).is_none() {
                    return Vec::new();
                }
                match action {
                    GroupBulkAction::MarkRead => {
                        self.send_group_bulk(group_id, ChatBulkAction::MarkRead)
                    }
                    GroupBulkAction::Settle => {
                        self.send_group_bulk(group_id, ChatBulkAction::Settle)
                    }
                    GroupBulkAction::Archive => {
                        self.group_confirm = Some(group_id);
                        // The count in the question comes from the daemon, not the loaded page.
                        vec![Effect::LoadChatGroups]
                    }
                }
            }
            Event::GroupArchiveConfirmed => match self.group_confirm.take() {
                Some(group_id) => self.send_group_bulk(group_id, ChatBulkAction::Archive),
                None => Vec::new(),
            },
            Event::GroupArchiveCancelled => {
                self.group_confirm = None;
                Vec::new()
            }
            Event::BulkDone { action, result } => self.bulk_done(action, result),
            Event::BulkUndone { token, result } => self.bulk_undone(token, result),
            Event::BulkFailed { action, failure } => {
                self.picks.sent = None;
                vec![Effect::Toast(Toast::error_from(
                    format!("Could not {} the threads", verb(action)),
                    &failure,
                ))]
            }
            _ => Vec::new(),
        }
    }

    fn send_bulk(&mut self, action: ChatBulkAction, group_id: Option<ChatGroupId>) -> Vec<Effect> {
        self.send_bulk_until(action, group_id, None)
    }

    /// Snooze the picked threads until `until`, or with `None` until something wakes them.
    pub(super) fn bulk_snooze(&mut self, until: Option<UnixMillis>) -> Vec<Effect> {
        if self.archived {
            return Vec::new();
        }
        self.send_bulk_until(ChatBulkAction::Snooze, None, until)
    }

    /// "3 threads", for what is picked; `None` while nothing listed is.
    pub(super) fn picked_label(&self) -> Option<String> {
        let count = self.picked_listed().len();
        (count > 0).then(|| threads(count))
    }

    fn send_bulk_until(
        &mut self,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
    ) -> Vec<Effect> {
        let ids = self.picked_listed();
        self.send_ids(ids, action, group_id, until, true)
    }

    /// A batch is on its way: another waits for its answer.
    pub(super) const fn bulk_busy(&self) -> bool {
        self.picks.sent.is_some()
    }

    /// One `chat.bulk` call for `ids`, unless one is in flight. `picked` says they are the
    /// selection.
    pub(super) fn send_ids(
        &mut self,
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
        picked: bool,
    ) -> Vec<Effect> {
        if self.bulk_busy() || ids.is_empty() {
            return Vec::new();
        }
        if let Some(rest) = offline::rest_action(action, until)
            && ids.iter().any(|id| self.queues(*id))
        {
            let effects = self.rest(&ids, rest, true);
            if picked {
                self.clear_picks();
            }
            return effects;
        }
        if !self.online {
            return Vec::new();
        }
        // A match the list has not loaded is known from what the search resolved.
        let before = ids
            .iter()
            .filter_map(|id| {
                let chat = self
                    .chat(*id)
                    .map(|row| &row.chat)
                    .or_else(|| self.resolved.get(id))?;
                Some((*id, Prior::of(chat)))
            })
            .collect();
        self.picks.sent = Some(Sent { before, picked });
        vec![Effect::BulkChats {
            ids,
            action,
            group_id,
            until,
            from_group_id: None,
        }]
    }

    /// One `chat.bulk` over a group: the daemon takes the members, loaded here or not.
    fn send_group_bulk(&mut self, group_id: ChatGroupId, action: ChatBulkAction) -> Vec<Effect> {
        if !self.online || self.bulk_busy() {
            return Vec::new();
        }
        // The loaded members, for the undo; the daemon may change more, which undo as from active.
        let before = self
            .rows
            .iter()
            .filter(|row| row.chat.group_id == Some(group_id))
            .map(|row| (row.chat.id, Prior::of(&row.chat)))
            .collect();
        self.picks.sent = Some(Sent {
            before,
            picked: false,
        });
        vec![Effect::BulkChats {
            ids: Vec::new(),
            action,
            group_id: None,
            until: None,
            from_group_id: Some(group_id),
        }]
    }

    /// The group menu's group-wide actions.
    pub(super) fn group_actions(&self) -> GroupActionsView {
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.bulk_busy() {
            Some("Working on the selection…".to_owned())
        } else {
            None
        };
        GroupActionsView {
            note: "Acts on the threads showing in this group. Settled and snoozed threads keep their group and are left alone.".to_owned(),
            enabled: disabled_reason.is_none(),
            disabled_reason,
        }
    }

    /// How many threads Archive all would archive: what the daemon last counted, or the loaded
    /// ones when that is more.
    fn group_showing(&self, group_id: ChatGroupId) -> usize {
        let loaded = self
            .rows
            .iter()
            .filter(|item| {
                item.chat.group_id == Some(group_id)
                    && item.chat.settled_at.is_none()
                    && item.chat.archived_at.is_none()
            })
            .count();
        let counted = self.group(group_id).map_or(0, |group| {
            usize::try_from(group.thread_count).unwrap_or(usize::MAX)
        });
        loaded.max(counted)
    }

    /// Archive all's question, naming the count.
    pub(super) fn group_confirm_view(&self) -> Option<ChatBulkConfirmView> {
        let group = self.group(self.group_confirm?)?;
        let n = threads(self.group_showing(group.id));
        Some(ChatBulkConfirmView {
            title: format!("Archive {n}?"),
            message: format!(
                "Archives every thread showing in “{}”, including any not loaded here.",
                group.name
            ),
            confirm_label: format!("Archive {n}"),
        })
    }

    fn bulk_done(&mut self, action: ChatBulkAction, result: ChatBulkResult) -> Vec<Effect> {
        let sent = self.picks.sent.take();
        let changed = result.changed.len();
        let undo = undo_kind(action).map(|kind| {
            let before = sent.as_ref().map(|sent| &sent.before);
            let chats: Vec<UndoChat> = result
                .changed
                .iter()
                .map(|chat| UndoChat {
                    chat_id: chat.id,
                    title: chat.title.clone(),
                    prior: before
                        .and_then(|before| before.get(&chat.id))
                        .copied()
                        .unwrap_or_default(),
                    queued: None,
                })
                .filter(|chat| before.is_none() || !was_already(kind, &chat.prior))
                .collect();
            (kind, chats)
        });
        let counts_move = matches!(action, ChatBulkAction::Snooze | ChatBulkAction::Wake)
            || result
                .changed
                .iter()
                .any(|chat| self.chat(chat.id).is_some_and(|row| is_snoozed(&row.chat)));
        // A refused chat's title, from the rows, before the changed ones are moved about.
        let failures: Vec<String> = result
            .failed
            .iter()
            .map(|failure| {
                let title = self.chat(failure.id).map_or_else(
                    || "a thread".to_owned(),
                    |row| format!("“{}”", row.chat.title),
                );
                format!("{title} ({})", failure.message)
            })
            .collect();
        for chat in result.changed {
            self.picks.picked.remove(&chat.id);
            if action == ChatBulkAction::Delete {
                if self.reading == Some(chat.id) {
                    self.reading = None;
                }
                self.drop_hit(chat.id);
                self.remove(chat.id);
            } else if self.chat(chat.id).is_some() {
                let (running, attention, detail) = self.state_of(chat.id);
                self.upsert(ChatListItem {
                    chat,
                    running,
                    attention,
                    detail,
                });
            }
        }
        // What was refused stays picked, so it can be looked at and tried again. A dragged range is
        // not the selection, which stays as it is.
        if sent.is_none_or(|sent| sent.picked) {
            let refused: HashSet<ChatId> = result.failed.iter().map(|f| f.id).collect();
            self.picks.picked.retain(|id| refused.contains(id));
            if self.picks.anchor.is_some_and(|id| !refused.contains(&id)) {
                self.picks.anchor = None;
            }
        }
        let mut effects = Vec::new();
        let mut undoable = false;
        if let Some((kind, chats)) = undo
            && !chats.is_empty()
        {
            undoable = true;
            effects.extend(self.show_undo(chats, kind, true));
        }
        if failures.is_empty() {
            self.error = None;
            // The undo says what was done.
            if changed > 0 && !undoable {
                let title = format!("{} {}", threads(changed), past(action));
                let title = title[..1].to_uppercase() + &title[1..];
                effects.push(Effect::Toast(Toast::success(title)));
            }
        } else {
            self.error = Some(format!(
                "{} of {} not {}: {}",
                failures.len(),
                threads(changed + failures.len()),
                past(action),
                failures.join("; ")
            ));
        }
        if matches!(action, ChatBulkAction::Archive | ChatBulkAction::Delete) {
            effects.extend(self.recount());
        }
        // The Snoozed header's count, as for one chat.
        if counts_move && self.state_counts.is_some() {
            effects.push(self.state_count_effect());
        }
        effects.extend(self.read_open_chat());
        // A group action changed threads that may not be loaded: the counts come from the daemon.
        if changed > 0 {
            effects.push(Effect::LoadChatGroups);
        }
        effects
    }

    /// What the Undo of a batch sends: every chat it changed, each with the steps back.
    pub(super) fn restore_effect(&self) -> Option<Effect> {
        let Undo {
            chats, kind, token, ..
        } = self.undo.as_ref()?;
        let now = self.clock.now_ms();
        // A pin goes on top of the pinned ones, so the chats are pinned again from the lowest one
        // up (one with no order sorts last): they come back in the order they had.
        let mut chats: Vec<&UndoChat> = chats.iter().collect();
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.prior.pin_order.unwrap_or(i64::MAX)));
        Some(Effect::RestoreChats {
            token: *token,
            chats: chats
                .into_iter()
                .map(|chat| ChatRestore {
                    chat_id: chat.chat_id,
                    steps: restore_steps(*kind, &chat.prior, now),
                })
                .collect(),
        })
    }

    /// The chats a batch's undo restored go back to their place. What could not be restored is
    /// named, and stays on offer while the undo is still showing.
    fn bulk_undone(&mut self, token: u64, result: ChatBulkResult) -> Vec<Effect> {
        let mut effects = Vec::new();
        let total = result.changed.len() + result.failed.len();
        for chat in result.changed {
            let (running, attention, detail) = self.state_of(chat.id);
            self.upsert(ChatListItem {
                chat,
                running,
                attention,
                detail,
            });
        }
        if let Some(undo) = self.undo.as_mut().filter(|undo| undo.token == token) {
            undo.chats
                .retain(|chat| result.failed.iter().any(|f| f.id == chat.chat_id));
            undo.restoring = false;
            if undo.chats.is_empty() {
                self.undo = None;
            }
        }
        if let Some(first) = result.failed.first() {
            effects.push(Effect::Toast(Toast::error(
                format!("{} of {} not restored", result.failed.len(), threads(total)),
                first.message.clone(),
            )));
        }
        effects.extend(self.recount());
        if self.state_counts.is_some() {
            effects.push(self.state_count_effect());
        }
        effects.extend(self.read_open_chat());
        effects
    }

    /// The bulk bar for `view`'s sections; `None` while nothing listed is picked.
    pub(super) fn bulk_view(&self, view: &ChatListView) -> Option<ChatBulkView> {
        if self.picks.picked.is_empty() {
            return None;
        }
        let all = listed(&view.sections, true);
        let count = all
            .iter()
            .filter(|id| self.picks.picked.contains(id))
            .count();
        if count == 0 {
            return None;
        }
        let shown = listed(&view.sections, false);
        let every = shown.iter().all(|id| self.picks.picked.contains(id));
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.bulk_busy() {
            Some("Working on the selection…".to_owned())
        } else {
            None
        };
        let mut group_targets: Vec<GroupTargetView> = self
            .groups
            .iter()
            .map(|group| GroupTargetView {
                kind: GroupTargetKind::Group,
                group_id: Some(group.id.to_string()),
                label: group.name.clone(),
            })
            .collect();
        group_targets.push(GroupTargetView {
            kind: GroupTargetKind::RemoveFromGroup,
            group_id: None,
            label: "Remove from group".to_owned(),
        });
        let every_snoozed = view
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .filter(|row| row.picked)
            .all(|row| row.snoozed);
        let n = threads(count);
        Some(ChatBulkView {
            count: u32::try_from(count).unwrap_or(u32::MAX),
            label: format!("{count} selected"),
            select_all_label: (!every).then(|| format!("Select all {}", shown.len())),
            busy: self.bulk_busy(),
            can_act: disabled_reason.is_none(),
            can_rest: !self.archived && !self.bulk_busy(),
            disabled_reason,
            can_archive: !self.archived,
            can_settle: !self.archived,
            can_move: !self.archived,
            can_snooze: !self.archived,
            snooze_presets: snooze::presets(self.clock.now_ms(), &self.zone),
            can_wake: !self.archived && every_snoozed,
            group_targets,
            confirm_delete: self.picks.confirming.then(|| ChatBulkConfirmView {
                title: format!("Delete {n}?"),
                message: "Deleted threads leave the list and search. A thread that is running \
                          is skipped."
                    .to_owned(),
                confirm_label: format!("Delete {n}"),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatBulkFailure, ChatListItem};

    use super::super::tests::{NOW, item, load, screen};
    use super::*;
    use crate::snooze::SnoozePreset;

    fn ids(screen: &ChatListScreen) -> Vec<ChatId> {
        listed(&screen.view(None).sections, false)
    }

    fn picked(screen: &ChatListScreen) -> Vec<ChatId> {
        ids(screen)
            .into_iter()
            .filter(|id| screen.is_picked(*id))
            .collect()
    }

    fn five() -> ChatListScreen {
        let rows: Vec<ChatListItem> = ["a", "b", "c", "d", "e"]
            .iter()
            .zip(0_i64..)
            .map(|(title, i)| item(title, 1_000 - i, false, false))
            .collect();
        let mut screen = screen();
        load(&mut screen, rows, None);
        screen
    }

    fn pick(screen: &mut ChatListScreen, index: usize, mode: PickMode) {
        let chat_id = ids(screen)[index];
        screen.update(Event::PickTapped { chat_id, mode });
    }

    #[test]
    fn toggle_picks_and_unpicks_one_row() {
        let mut screen = five();
        let order = ids(&screen);
        pick(&mut screen, 1, PickMode::Toggle);
        pick(&mut screen, 3, PickMode::Toggle);
        assert_eq!(picked(&screen), vec![order[1], order[3]]);
        pick(&mut screen, 1, PickMode::Toggle);
        assert_eq!(picked(&screen), vec![order[3]]);
        let bar = screen
            .view(None)
            .bulk
            .expect("a bar while something is picked");
        assert_eq!(bar.label, "1 selected");
        assert_eq!(bar.select_all_label.as_deref(), Some("Select all 5"));
        pick(&mut screen, 3, PickMode::Toggle);
        assert!(screen.view(None).bulk.is_none());
    }

    #[test]
    fn range_picks_from_the_last_picked_row_either_way() {
        let mut screen = five();
        let order = ids(&screen);
        pick(&mut screen, 1, PickMode::Toggle);
        pick(&mut screen, 3, PickMode::Range);
        assert_eq!(picked(&screen), order[1..=3].to_vec());
        // The anchor is now the shift-clicked row: a range upwards runs from there.
        screen.update(Event::PicksCleared);
        pick(&mut screen, 4, PickMode::Toggle);
        pick(&mut screen, 2, PickMode::Range);
        assert_eq!(picked(&screen), order[2..=4].to_vec());
    }

    #[test]
    fn range_without_an_anchor_picks_one_row() {
        let mut screen = five();
        let order = ids(&screen);
        pick(&mut screen, 2, PickMode::Range);
        assert_eq!(picked(&screen), vec![order[2]]);
    }

    #[test]
    fn range_runs_across_sections_in_drawn_order() {
        let mut screen = five();
        let order = ids(&screen);
        // Pin "c": it leads in Pinned, ahead of the date bucket holding the others.
        let pinned = screen.chat(order[2]).map(|row| row.chat.clone());
        let mut pinned = pinned.expect("c is loaded");
        pinned.pinned = true;
        screen.update(Event::Updated { chat: pinned });
        let order = ids(&screen);
        let sections = screen.view(None).sections;
        assert!(sections.len() >= 2, "Pinned and a date section");
        pick(&mut screen, 0, PickMode::Toggle);
        pick(&mut screen, 2, PickMode::Range);
        assert_eq!(picked(&screen), order[0..=2].to_vec());
    }

    #[test]
    fn range_skips_collapsed_projects() {
        use crate::ChatGrouping;
        use ot_client::domain::{ChatPlace, ProjectId};
        let (a, b) = (ProjectId::new_v7(), ProjectId::new_v7());
        let mut screen = screen();
        let mk = |title: &str, at: i64, id: ProjectId, name: &str| {
            let mut row = item(title, at, false, false);
            row.detail.place = Some(ChatPlace {
                project: Some(name.to_owned()),
                project_id: Some(id),
                branch: None,
            });
            row
        };
        load(
            &mut screen,
            vec![
                mk("a1", NOW - 1000, a, "Alpha"),
                mk("b1", NOW - 2000, b, "Beta"),
                mk("b2", NOW - 3000, b, "Beta"),
                mk("c1", NOW - 4000, a, "Alpha"),
            ],
            None,
        );
        screen.update(Event::GroupingChanged(ChatGrouping::Project));
        screen.update(Event::ProjectToggled { project_id: b });
        // Alpha's two rows are listed; Beta's are hidden.
        let order = ids(&screen);
        assert_eq!(order.len(), 2);
        pick(&mut screen, 0, PickMode::Toggle);
        pick(&mut screen, 1, PickMode::Range);
        assert_eq!(picked(&screen), order);
        assert_eq!(screen.picks.picked.len(), 2);
    }

    #[test]
    fn select_all_and_escape() {
        let mut screen = five();
        pick(&mut screen, 0, PickMode::Toggle);
        screen.update(Event::PickAll);
        let bar = screen.view(None).bulk.expect("bar");
        assert_eq!(bar.count, 5);
        assert_eq!(bar.select_all_label, None);
        screen.update(Event::PicksCleared);
        assert!(screen.view(None).bulk.is_none());
    }

    #[test]
    fn delete_asks_once_and_names_the_count() {
        let mut screen = five();
        pick(&mut screen, 0, PickMode::Toggle);
        pick(&mut screen, 2, PickMode::Range);
        assert!(
            screen
                .update(Event::BulkTapped(BulkAction::Delete))
                .is_empty()
        );
        let confirm = screen.view(None).bulk.and_then(|bar| bar.confirm_delete);
        let confirm = confirm.expect("Delete asks");
        assert_eq!(confirm.title, "Delete 3 threads?");
        assert_eq!(confirm.confirm_label, "Delete 3 threads");
        let effects = screen.update(Event::BulkDeleteConfirmed);
        assert!(
            matches!(&effects[..], [Effect::BulkChats { ids, action: ChatBulkAction::Delete, .. }] if ids.len() == 3),
            "{effects:?}"
        );
        // A second confirm sends nothing.
        assert!(screen.update(Event::BulkDeleteConfirmed).is_empty());
    }

    #[test]
    fn a_partly_failed_batch_names_the_threads_left_unchanged_and_keeps_them_picked() {
        let mut screen = five();
        let order = ids(&screen);
        screen.update(Event::PickAll);
        let effects = screen.update(Event::BulkTapped(BulkAction::Archive));
        assert!(matches!(&effects[..], [Effect::BulkChats { ids, .. }] if *ids == order));
        let mut changed = Vec::new();
        for id in &order[..3] {
            let mut archived = screen.chat(*id).map(|row| row.chat.clone()).expect("row");
            archived.archived_at = Some(ot_client::domain::UnixMillis(2_000));
            changed.push(archived);
        }
        let result = ChatBulkResult {
            changed,
            failed: order[3..]
                .iter()
                .map(|id| ChatBulkFailure {
                    id: *id,
                    message: "a delegated chat is running".to_owned(),
                })
                .collect(),
        };
        screen.update(Event::BulkDone {
            action: ChatBulkAction::Archive,
            result,
        });
        let view = screen.view(None);
        let banner = view.banner.expect("the refusals are named");
        assert!(
            banner.starts_with("2 of 5 threads not archived"),
            "{banner}"
        );
        assert!(
            banner.contains("“d” (a delegated chat is running)"),
            "{banner}"
        );
        assert!(banner.contains("“e”"), "{banner}");
        assert_eq!(picked(&screen), order[3..].to_vec());
        assert_eq!(
            ids(&screen),
            order[3..].to_vec(),
            "the archived ones left the list"
        );
    }

    #[test]
    fn a_clean_batch_clears_the_selection_and_says_so() {
        let mut screen = five();
        let order = ids(&screen);
        pick(&mut screen, 0, PickMode::Toggle);
        screen.update(Event::BulkTapped(BulkAction::MarkRead));
        let chat = screen
            .chat(order[0])
            .map(|row| row.chat.clone())
            .expect("row");
        let effects = screen.update(Event::BulkDone {
            action: ChatBulkAction::MarkRead,
            result: ChatBulkResult {
                changed: vec![chat],
                failed: Vec::new(),
            },
        });
        assert!(screen.view(None).bulk.is_none());
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Toast(t) if t.0.title == "1 thread marked read")),
            "{effects:?}"
        );
    }

    #[test]
    fn bulk_snooze_sends_the_presets_time_and_wake_shows_once_all_are_snoozed() {
        let mut screen = five();
        let order = ids(&screen);
        pick(&mut screen, 0, PickMode::Toggle);
        pick(&mut screen, 1, PickMode::Range);
        let bar = screen.view(None).bulk.expect("bar");
        assert!(bar.can_snooze && !bar.can_wake);
        assert_eq!(bar.snooze_presets.len(), SnoozePreset::ALL.len());
        let now = screen.clock.now_ms();
        let effects = screen.update(Event::SnoozeChosen {
            chat_id: None,
            preset: SnoozePreset::InThreeHours,
        });
        let [
            Effect::BulkChats {
                ids: sent,
                action: ChatBulkAction::Snooze,
                until: Some(until),
                ..
            },
        ] = &effects[..]
        else {
            panic!("{effects:?}");
        };
        assert_eq!(*sent, order[..2]);
        assert_eq!(until.0, now + 3 * 3_600_000);
        let until = *until;

        // Open Snoozed so the two are listed there, then pick them.
        let effects = screen.update(Event::SnoozedToggled);
        let [Effect::LoadChats { generation, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        screen.update(Event::SnoozedLoaded {
            generation,
            more: false,
            page: ot_client::Page {
                items: Vec::new(),
                next: None,
            },
        });
        let changed = order[..2]
            .iter()
            .map(|id| {
                let mut chat = screen.chat(*id).map(|r| r.chat.clone()).expect("row");
                chat.snoozed_at = Some(UnixMillis(now));
                chat.snoozed_until = Some(until);
                chat
            })
            .collect();
        screen.update(Event::BulkDone {
            action: ChatBulkAction::Snooze,
            result: ChatBulkResult {
                changed,
                failed: Vec::new(),
            },
        });
        for id in &order[..2] {
            screen.update(Event::PickTapped {
                chat_id: *id,
                mode: PickMode::Toggle,
            });
        }
        assert!(screen.view(None).bulk.expect("bar").can_wake);
        let effects = screen.update(Event::BulkTapped(BulkAction::Wake));
        assert!(
            matches!(&effects[..], [Effect::BulkChats { ids, action: ChatBulkAction::Wake, .. }] if ids.len() == 2),
            "{effects:?}"
        );
    }

    #[test]
    fn the_undo_puts_each_chat_back_as_it_was() {
        use RestoreStep::{Pin, Settle, Snooze, Unarchive, Unsettle, Wake};
        let now = 1_000;
        let later = Some(UnixMillis(2_000));
        let prior = |pinned, settled, snoozed| Prior {
            pinned,
            settled,
            snoozed,
            pin_order: None,
        };
        let plain = prior(false, false, None);
        let parked = prior(false, true, None);
        let napping = prior(true, false, Some(later));
        let overdue = prior(false, false, Some(Some(UnixMillis(500))));
        for (kind, prior, steps) in [
            (UndoKind::Settle, plain, vec![Unsettle]),
            (UndoKind::Settle, napping, vec![Pin, Snooze(later)]),
            (UndoKind::Settle, overdue, vec![Unsettle]),
            (UndoKind::Unsettle, parked, vec![Settle]),
            (UndoKind::Archive, plain, vec![Unarchive]),
            (UndoKind::Archive, parked, vec![Unarchive, Settle]),
            (UndoKind::Archive, napping, vec![Unarchive, Snooze(later)]),
            (UndoKind::Snooze, plain, vec![Wake]),
            (UndoKind::Snooze, parked, vec![Settle]),
            (UndoKind::Snooze, napping, vec![Snooze(later)]),
            (UndoKind::Wake, napping, vec![Snooze(later)]),
        ] {
            assert_eq!(
                restore_steps(kind, &prior, now),
                steps,
                "{kind:?} {prior:?}"
            );
        }
    }

    #[test]
    fn the_bars_settle_snooze_and_archive_offer_one_undo() {
        for (action, message) in [
            (ChatBulkAction::Settle, "Settled 2 threads"),
            (ChatBulkAction::Snooze, "Snoozed 2 threads"),
            (ChatBulkAction::Archive, "Archived 2 threads"),
        ] {
            let mut screen = five();
            let order = ids(&screen);
            pick(&mut screen, 0, PickMode::Toggle);
            pick(&mut screen, 1, PickMode::Range);
            screen.update(match action {
                ChatBulkAction::Settle => Event::BulkTapped(BulkAction::Settle),
                ChatBulkAction::Archive => Event::BulkTapped(BulkAction::Archive),
                _ => Event::SnoozeChosen {
                    chat_id: None,
                    preset: SnoozePreset::UntilWoken,
                },
            });
            let changed = order[..2]
                .iter()
                .map(|id| screen.chat(*id).expect("row").chat.clone())
                .collect();
            let effects = screen.update(Event::BulkDone {
                action,
                result: ChatBulkResult {
                    changed,
                    failed: Vec::new(),
                },
            });
            assert!(
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::ExpireUndo { .. })),
                "{effects:?}"
            );
            let undo = screen.view(None).undo.expect("an undo");
            assert_eq!(undo.message, message);
            let effects = screen.update(Event::UndoTapped);
            assert!(
                matches!(&effects[..], [Effect::RestoreChats { chats, .. }] if chats.len() == 2),
                "{effects:?}"
            );
        }
    }

    #[test]
    fn a_chat_that_was_settled_already_is_not_in_the_undo() {
        let mut screen = five();
        let order = ids(&screen);
        screen.picks.sent = Some(Sent {
            before: order[..2]
                .iter()
                .zip([true, false])
                .map(|(id, settled)| {
                    let prior = Prior {
                        settled,
                        ..Prior::default()
                    };
                    (*id, prior)
                })
                .collect(),
            picked: true,
        });
        let changed = order[..2]
            .iter()
            .map(|id| screen.chat(*id).expect("row").chat.clone())
            .collect();
        screen.update(Event::BulkDone {
            action: ChatBulkAction::Settle,
            result: ChatBulkResult {
                changed,
                failed: Vec::new(),
            },
        });
        let undo = screen.view(None).undo.expect("an undo");
        assert_eq!(undo.message, "Settled “b”");
    }

    #[test]
    fn a_picked_time_for_the_selection_names_its_count() {
        let mut screen = five();
        screen.update(Event::PickAll);
        screen.update(Event::SnoozeChosen {
            chat_id: None,
            preset: SnoozePreset::PickTime,
        });
        let dialog = screen.view(None).snooze.expect("the dialog");
        assert_eq!(dialog.title, "Snooze 5 threads");
        assert!(dialog.chat_id.is_none() && dialog.picker.is_some_and(|p| p.can_save));
        let effects = screen.update(Event::SnoozeSaved);
        assert!(
            matches!(&effects[..], [Effect::BulkChats { ids, until: Some(_), .. }] if ids.len() == 5),
            "{effects:?}"
        );
    }
}
