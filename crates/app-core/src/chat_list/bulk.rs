//! Picking many threads in the list and acting on them at once (board 1 of the threads revamp).
//!
//! A row's box toggles it, shift-click picks every row between the last picked one and the clicked
//! one (across sections, in the order the list draws them; a collapsed section's rows are skipped),
//! alt-click toggles one more, and Esc clears. While anything is picked, the view's
//! [`ChatBulkView`] replaces the tab strip: the count, Archive, Settle, Move to group, Mark read,
//! Delete (asked once for the whole selection) and "Select all N".
//!
//! Every action is one `chat.bulk` call. The daemon handles each chat as the one-chat method would
//! and answers with the chats changed and those it refused; the refused ones stay picked and the
//! banner names them with the reason, so a partly failed batch can be read and retried.

use std::collections::HashSet;

use ot_client::domain::{ChatBulkAction, ChatBulkResult, ChatGroupId, ChatId, ChatListItem};

use super::{
    ChatListScreen, ChatListView, ChatSectionView, Event, GroupTargetKind, GroupTargetView,
};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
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
    MarkRead,
    /// Opens the confirmation; nothing is deleted until [`Event::BulkDeleteConfirmed`].
    Delete,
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
    /// Why they do not, when they do not.
    pub disabled_reason: Option<String>,
    /// Archive, Settle and Move to group are offered (not in the archived view).
    pub can_archive: bool,
    pub can_settle: bool,
    pub can_move: bool,
    /// The Move to group menu: every group, then "Remove from group".
    pub group_targets: Vec<GroupTargetView>,
    /// Delete is asking.
    pub confirm_delete: Option<ChatBulkConfirmView>,
}

/// The selection's own state, kept on [`ChatListScreen`].
#[derive(Debug, Default)]
pub(super) struct Picks {
    picked: HashSet<ChatId>,
    /// The row a shift-click ranges from: the last one clicked.
    anchor: Option<ChatId>,
    busy: bool,
    confirming: bool,
}

fn threads(count: usize) -> String {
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
        ChatBulkAction::SetGroup => "moved",
        ChatBulkAction::MarkRead => "marked read",
        ChatBulkAction::Delete => "deleted",
    }
}

const fn verb(action: ChatBulkAction) -> &'static str {
    match action {
        ChatBulkAction::Archive => "archive",
        ChatBulkAction::Settle => "settle",
        ChatBulkAction::SetGroup => "move",
        ChatBulkAction::MarkRead => "mark read",
        ChatBulkAction::Delete => "delete",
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
                BulkAction::MarkRead => self.send_bulk(ChatBulkAction::MarkRead, None),
                BulkAction::Archive | BulkAction::Settle => Vec::new(),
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
            Event::BulkDone { action, result } => self.bulk_done(action, result),
            Event::BulkFailed { action, failure } => {
                self.picks.busy = false;
                vec![Effect::Toast(Toast::error_from(
                    format!("Could not {} the threads", verb(action)),
                    &failure,
                ))]
            }
            _ => Vec::new(),
        }
    }

    fn send_bulk(&mut self, action: ChatBulkAction, group_id: Option<ChatGroupId>) -> Vec<Effect> {
        if !self.online || self.picks.busy {
            return Vec::new();
        }
        let ids = self.picked_listed();
        if ids.is_empty() {
            return Vec::new();
        }
        self.picks.busy = true;
        vec![Effect::BulkChats {
            ids,
            action,
            group_id,
        }]
    }

    fn bulk_done(&mut self, action: ChatBulkAction, result: ChatBulkResult) -> Vec<Effect> {
        self.picks.busy = false;
        let changed = result.changed.len();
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
            } else {
                let (running, attention, detail) = self.state_of(chat.id);
                self.upsert(ChatListItem {
                    chat,
                    running,
                    attention,
                    detail,
                });
            }
        }
        // What was refused stays picked, so it can be looked at and tried again.
        let refused: HashSet<ChatId> = result.failed.iter().map(|f| f.id).collect();
        self.picks.picked.retain(|id| refused.contains(id));
        if self.picks.anchor.is_some_and(|id| !refused.contains(&id)) {
            self.picks.anchor = None;
        }
        let mut effects = Vec::new();
        if failures.is_empty() {
            self.error = None;
            if changed > 0 {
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
        } else if self.picks.busy {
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
        let n = threads(count);
        Some(ChatBulkView {
            count: u32::try_from(count).unwrap_or(u32::MAX),
            label: format!("{count} selected"),
            select_all_label: (!every).then(|| format!("Select all {}", shown.len())),
            busy: self.picks.busy,
            can_act: disabled_reason.is_none(),
            disabled_reason,
            can_archive: !self.archived,
            can_settle: !self.archived,
            can_move: !self.archived,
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

    use super::super::tests::{item, load, screen};
    use super::*;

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
}
