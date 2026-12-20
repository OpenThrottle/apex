//! Dragging a row's quick button over other rows to act on all of them (plan 01a29436).
//!
//! The button does the one thing that moves the row on: Settle an active thread, Reactivate a
//! settled one, Wake a snoozed one. Pressed and released on its own row it is that row's menu entry,
//! undo included. Dragged, it marks every row from the pressed one to the one under the pointer, in
//! the order drawn and within the pressed row's section (past the section's end the range stops
//! there); only rows with the same quick action count, so a Settle dragged over the filter's matches
//! skips the settled ones. Releasing sends one `chat.bulk` for the range ([`super::bulk`]), with one
//! undo. Esc, or releasing outside the list, changes nothing.
//!
//! The UI reports what the pointer does ([`ChatRangeInput`]); which rows that marks is worked out
//! here from the rows on screen, so a live change mid-drag never acts on a row that is not marked.

use ot_client::domain::{Chat, ChatBulkAction, ChatId};

use super::bulk::threads;
use super::{ChatListScreen, ChatListView, ChatSectionView, RowAction, is_settled};
use crate::effect::Effect;
use crate::snooze::is_snoozed;

/// The button a row shows on hover and keyboard focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowQuickActionView {
    /// [`RowAction::Settle`], [`RowAction::Reactivate`] or [`RowAction::Wake`]: a keyboard press
    /// sends it as `Intent::ChatRowAction`.
    pub action: RowAction,
    pub label: String,
    /// It works: without the daemon too, where the action waits in the offline queue.
    pub enabled: bool,
}

/// The range being dragged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRangeView {
    /// "Settle 4 threads", or that releasing here cancels.
    pub label: String,
    /// How many rows are marked ([`super::ChatRowView::in_range`]); 0 while the pointer is outside
    /// the list.
    pub count: u32,
}

/// What the pointer does with a row's quick button (`Intent::DragChats`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatRangeInput {
    /// Pressed on this row.
    Start { chat_id: String },
    /// Now over this row.
    Over { chat_id: String },
    /// Now outside the list: releasing here cancels.
    Leave,
    /// Released: act on the marked rows.
    Release,
    /// Esc, or the press was taken away.
    Cancel,
}

#[derive(Debug)]
pub(super) struct Range {
    /// The row the button was pressed on.
    anchor: ChatId,
    action: RowAction,
    /// The row last under the pointer; `None` outside the list.
    over: Option<ChatId>,
}

/// `chat.bulk`'s name for a quick action.
const fn bulk_action(action: RowAction) -> Option<ChatBulkAction> {
    match action {
        RowAction::Settle => Some(ChatBulkAction::Settle),
        RowAction::Reactivate => Some(ChatBulkAction::Unsettle),
        RowAction::Wake => Some(ChatBulkAction::Wake),
        _ => None,
    }
}

/// Where the row of `id` is drawn: its section, and its place in it.
fn place(sections: &[ChatSectionView], id: ChatId) -> Option<(usize, usize)> {
    let id = id.to_string();
    sections.iter().enumerate().find_map(|(at, section)| {
        let row = section.rows.iter().position(|row| row.id == id)?;
        (!section.collapsed).then_some((at, row))
    })
}

impl Range {
    /// The rows marked in `sections`: the section's index and the marked rows' places in it.
    fn marked(&self, sections: &[ChatSectionView]) -> Option<(usize, Vec<usize>)> {
        let (section, from) = place(sections, self.anchor)?;
        let rows = &sections[section].rows;
        let to = match place(sections, self.over?) {
            Some((other, _)) if other < section => 0,
            Some((other, _)) if other > section => rows.len() - 1,
            Some((_, row)) => row,
            // The row under the pointer has left the list.
            None => from,
        };
        let fits = |row: &usize| {
            rows[*row]
                .quick_action
                .as_ref()
                .is_some_and(|quick| quick.enabled && quick.action == self.action)
        };
        // The pressed row changed under the drag: its button is another one now.
        if !fits(&from) {
            return None;
        }
        Some((
            section,
            (from.min(to)..=from.max(to)).filter(fits).collect(),
        ))
    }
}

impl ChatListScreen {
    /// The quick button of a listed chat.
    pub(super) fn quick_action(&self, chat: &Chat) -> Option<RowQuickActionView> {
        if self.archived {
            return None;
        }
        let action = if is_settled(chat) {
            RowAction::Reactivate
        } else if is_snoozed(chat) {
            RowAction::Wake
        } else {
            RowAction::Settle
        };
        Some(RowQuickActionView {
            action,
            label: action.label().to_owned(),
            enabled: true,
        })
    }

    pub(super) fn handle_range(&mut self, input: &ChatRangeInput) -> Vec<Effect> {
        match input {
            ChatRangeInput::Start { chat_id } => {
                self.range = None;
                // A batch is in flight: a second one would be refused on release.
                if self.bulk_busy() {
                    return Vec::new();
                }
                let quick = chat_id.parse().ok().and_then(|id| {
                    let quick = self.quick_action(&self.chat(id)?.chat)?;
                    quick.enabled.then_some((id, quick.action))
                });
                self.range = quick.map(|(anchor, action)| Range {
                    anchor,
                    action,
                    over: Some(anchor),
                });
                Vec::new()
            }
            ChatRangeInput::Over { chat_id } => {
                if let (Some(range), Ok(id)) = (&mut self.range, chat_id.parse()) {
                    range.over = Some(id);
                }
                Vec::new()
            }
            ChatRangeInput::Leave => {
                if let Some(range) = &mut self.range {
                    range.over = None;
                }
                Vec::new()
            }
            ChatRangeInput::Cancel => {
                self.range = None;
                Vec::new()
            }
            ChatRangeInput::Release => self.release_range(),
        }
    }

    fn release_range(&mut self) -> Vec<Effect> {
        let Some(range) = self.range.take() else {
            return Vec::new();
        };
        let sections = self.view(None).sections;
        let Some((section, rows)) = range.marked(&sections) else {
            return Vec::new();
        };
        let ids: Vec<ChatId> = rows
            .iter()
            .filter_map(|row| sections[section].rows[*row].id.parse().ok())
            .collect();
        match (&ids[..], bulk_action(range.action)) {
            // Not dragged, or dragged back: the row's own action.
            ([id], _) => self.run_action(*id, range.action),
            (_, Some(action)) => self.send_ids(ids, action, None, None, false),
            (_, None) => Vec::new(),
        }
    }

    /// Mark the rows of the range being dragged in `view`, and say what releasing does.
    pub(super) fn draw_range(&self, view: &mut ChatListView) {
        let Some(range) = &self.range else {
            return;
        };
        let Some((section, rows)) = range.marked(&view.sections) else {
            if range.over.is_none() {
                view.range = Some(ChatRangeView {
                    label: "Release to cancel".to_owned(),
                    count: 0,
                });
            }
            return;
        };
        for row in &rows {
            view.sections[section].rows[*row].in_range = true;
        }
        view.range = Some(ChatRangeView {
            label: format!("{} {}", range.action.label(), threads(rows.len())),
            count: u32::try_from(rows.len()).unwrap_or(u32::MAX),
        });
    }
}

#[cfg(test)]
mod tests;
