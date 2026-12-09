//! The detail's Worktrees tab (Scheduled UX round, artboard 2c): the worktrees this schedule's
//! runs left behind, on the same model and methods as Settings › Worktrees
//! ([`ScheduledWorktrees`], scoped to the schedule). A header with the keep rule, the count and the
//! total size, and Remove all; then a table of branch, run, changes, size and when it goes, each
//! with a ⋯ menu (Open in terminal, Show in Finder, Remove).
//!
//! "When it goes" follows the daemon's cleanup (`ot_chat::scheduled_worktrees::cleanup_schedule`):
//! after a run settles, the schedule's worktrees beyond its newest `keep_worktrees`, or older than
//! `keep_days`, are removed unless they hold work no remote has. So a clean one goes after as many
//! more runs as it has places left, and one with work in it stays until the user removes it.

use ot_client::domain::{ScheduleDraft, Workspace};
use ot_client::{ScheduledWorktree, ScheduledWorktreeState};

use crate::app::Intent;
use crate::common::{OFFLINE_REASON, Tone};
use crate::route_toolbar::ToolbarActionView;
use crate::scheduled::relative_time;
use crate::scheduled_worktrees::{
    ScheduledWorktreeInput, ScheduledWorktreeRowView, ScheduledWorktrees,
};

use super::ScheduleDetailInput;

const DAY_MS: i64 = 86_400_000;

/// The Worktrees tab, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleWorktreesTabView {
    /// "Keeps the newest 5 clean worktrees, none older than 30 days. One with uncommitted or
    /// unpushed work stays until you remove it."; empty for a schedule that runs in a checkout.
    pub keep_rule: String,
    /// "3 worktrees · 120 MB"; `None` while there are none.
    pub summary: Option<String>,
    /// Removes every clean one; one with work in it stays (it needs its own confirm).
    pub remove_all: ToolbarActionView,
    /// Shown instead of the table: loading, offline, none yet, or a schedule that runs in a
    /// checkout and so makes no worktrees.
    pub empty_message: Option<String>,
    pub loading: bool,
    /// What the last removal did.
    pub notice: Option<String>,
    pub error: Option<String>,
    pub rows: Vec<ScheduleWorktreeRowView>,
    /// The removal being confirmed, for the dialog.
    pub confirm: Option<ScheduleWorktreeConfirmView>,
}

/// One worktree of the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleWorktreeRowView {
    /// The branch (`title`), path, run status, changes (`state_label`, `state_tone`), size and
    /// the run's chat, as Settings shows them.
    pub worktree: ScheduledWorktreeRowView,
    /// When its run happened: "2 h ago".
    pub run_when_label: String,
    /// The changes need a look before it goes: uncommitted, unpushed, moved or unknown.
    pub flagged: bool,
    /// "After 3 more runs", "Kept until you remove it", "In use by a run".
    pub removal_label: String,
    pub removal_tone: Tone,
    /// Open in terminal, Show in Finder, then Remove ("Remove…" when it asks first).
    pub menu: Vec<ToolbarActionView>,
}

/// "Remove this worktree?" for one with work in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleWorktreeConfirmView {
    pub checkout_id: String,
    /// "Remove schedule/nightly/3?"
    pub title: String,
    /// What removing it would lose.
    pub message: String,
    /// "Remove anyway": the only removal that forces.
    pub confirm: ToolbarActionView,
    pub cancel: ToolbarActionView,
}

fn input(input: ScheduledWorktreeInput) -> Intent {
    Intent::ScheduleDetail {
        input: ScheduleDetailInput::Worktrees { input },
    }
}

/// The tab for `list`, under `draft`'s keep rule (`None` while the schedule loads).
pub(super) fn tab_view(
    list: &ScheduledWorktrees,
    draft: Option<&ScheduleDraft>,
    online: bool,
    now: i64,
) -> ScheduleWorktreesTabView {
    let view = list.view();
    let in_checkout = draft.is_some_and(|d| matches!(d.workspace, Workspace::Checkout { .. }));
    let rows = list.rows();
    let empty_message = view.empty_message.as_ref().map(|message| {
        if online && rows.is_empty() && list.is_loaded() {
            if in_checkout {
                "This schedule runs in an existing checkout, so its runs leave no worktrees."
                    .to_owned()
            } else {
                "No run has left a worktree yet.".to_owned()
            }
        } else {
            message.clone()
        }
    });
    let summary = (!rows.is_empty()).then(|| {
        let count = rows.len();
        let mut text = format!(
            "{count} {}",
            if count == 1 { "worktree" } else { "worktrees" }
        );
        if let Some(size) = list.total_size(rows.iter().map(|r| r.checkout_id)) {
            text.push_str(" · ");
            text.push_str(&size);
        }
        text
    });
    let clean = rows
        .iter()
        .filter(|row| !row.in_use && !row.state.needs_confirm())
        .count();
    let remove_all =
        ToolbarActionView::new("Remove all", input(ScheduledWorktreeInput::RemoveClean));
    let remove_all = if !view.can_act {
        remove_all.disabled(
            view.disabled_reason
                .clone()
                .unwrap_or_else(|| "Wait for the list to finish.".to_owned()),
        )
    } else if clean == 0 {
        remove_all.disabled(if rows.is_empty() {
            "There are no worktrees to remove."
        } else {
            "Each one has work in it or is in use. Remove it from its ⋯ menu."
        })
    } else {
        remove_all
    };
    let table: Vec<ScheduleWorktreeRowView> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let worktree = list.row_view(row, view.can_act);
            let (removal_label, removal_tone) = removal(row, index, draft, now);
            ScheduleWorktreeRowView {
                run_when_label: relative_time(now, row.run_at.0),
                flagged: row.state.needs_confirm(),
                removal_label,
                removal_tone,
                menu: menu(row, &worktree, online),
                worktree,
            }
        })
        .collect();
    let confirm =
        table
            .iter()
            .find(|row| row.worktree.confirming)
            .map(|row| ScheduleWorktreeConfirmView {
                checkout_id: row.worktree.checkout_id.clone(),
                title: format!("Remove {}?", row.worktree.title),
                message: row.worktree.confirm_message.clone().unwrap_or_default(),
                confirm: ToolbarActionView::new(
                    row.worktree.confirm_label.clone(),
                    input(ScheduledWorktreeInput::Confirm {
                        checkout_id: row.worktree.checkout_id.clone(),
                    }),
                ),
                cancel: ToolbarActionView::new(
                    "Cancel",
                    input(ScheduledWorktreeInput::CancelConfirm),
                ),
            });
    ScheduleWorktreesTabView {
        keep_rule: draft
            .filter(|_| !in_checkout)
            .map_or_else(String::new, |d| keep_rule(d.keep_worktrees, d.keep_days)),
        summary,
        remove_all,
        empty_message,
        loading: view.loading,
        notice: view.notice,
        error: view.error,
        rows: table,
        confirm,
    }
}

/// "Keeps the newest 5 clean worktrees, none older than 30 days. …"
fn keep_rule(keep: u32, days: Option<u32>) -> String {
    let mut text = if keep == 1 {
        "Keeps the newest clean worktree".to_owned()
    } else {
        format!("Keeps the newest {keep} clean worktrees")
    };
    match days {
        Some(1) => text.push_str(", none older than 1 day"),
        Some(days) => text.push_str(&format!(", none older than {days} days")),
        None => {}
    }
    text.push_str(
        ". One with uncommitted or unpushed work stays until you remove it, and Remove all leaves it.",
    );
    text
}

/// When the daemon's cleanup will take it, from its place among the schedule's worktrees
/// (`index`, newest first) and its run's age.
fn removal(
    row: &ScheduledWorktree,
    index: usize,
    draft: Option<&ScheduleDraft>,
    now: i64,
) -> (String, Tone) {
    if row.in_use {
        return ("In use by a run".to_owned(), Tone::Active);
    }
    if row.state.needs_confirm() {
        return ("Kept until you remove it".to_owned(), Tone::Warning);
    }
    let Some(draft) = draft else {
        return (String::new(), Tone::Neutral);
    };
    let keep = usize::try_from(draft.keep_worktrees).unwrap_or(usize::MAX);
    let days_left = draft.keep_days.map(|days| {
        let until = row
            .run_at
            .0
            .saturating_add(i64::from(days).saturating_mul(DAY_MS));
        until.saturating_sub(now).div_euclid(DAY_MS) + 1
    });
    if index >= keep || days_left.is_some_and(|d| d <= 0) {
        return ("After the next run".to_owned(), Tone::Neutral);
    }
    let runs = keep - index;
    let runs_text = if runs == 1 {
        "After 1 more run".to_owned()
    } else {
        format!("After {runs} more runs")
    };
    let text = match days_left {
        Some(1) => format!("{runs_text} or 1 day"),
        Some(days) => format!("{runs_text} or {days} days"),
        None => runs_text,
    };
    (text, Tone::Neutral)
}

/// Open in terminal, Show in Finder, Remove.
fn menu(
    row: &ScheduledWorktree,
    worktree: &ScheduledWorktreeRowView,
    online: bool,
) -> Vec<ToolbarActionView> {
    let id = worktree.checkout_id.clone();
    let gone = (row.state == ScheduledWorktreeState::Missing).then_some("Its folder is gone.");
    let terminal = ToolbarActionView::new(
        "Open in terminal",
        Intent::ScheduleDetail {
            input: ScheduleDetailInput::OpenWorktreeTerminal {
                checkout_id: id.clone(),
            },
        },
    );
    let terminal = match gone {
        Some(reason) => terminal.disabled(reason),
        None if !online => terminal.disabled(OFFLINE_REASON),
        None => terminal,
    };
    let finder = ToolbarActionView::new(
        "Show in Finder",
        Intent::ScheduleDetail {
            input: ScheduleDetailInput::RevealWorktree {
                checkout_id: id.clone(),
            },
        },
    );
    let finder = match gone {
        Some(reason) => finder.disabled(reason),
        None => finder,
    };
    let remove = ToolbarActionView::new(
        worktree.remove_label.clone(),
        input(ScheduledWorktreeInput::Remove { checkout_id: id }),
    );
    let remove = if worktree.can_remove {
        remove
    } else {
        remove.disabled(
            worktree
                .remove_disabled_reason
                .clone()
                .unwrap_or_else(|| "Wait for the list to finish.".to_owned()),
        )
    };
    vec![terminal, finder, remove]
}
