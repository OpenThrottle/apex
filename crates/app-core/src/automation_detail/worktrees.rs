//! The detail's Worktrees tab (Automations UX round, artboard 2c): the worktrees this automation's
//! runs left behind, on the same model and methods as Settings › Worktrees
//! ([`AutomationWorktrees`], scoped to the automation). A header with the keep rule, the count and the
//! total size, and Remove all; then a table of branch, run, changes, size and when it goes, each
//! with a ⋯ menu (Open in terminal, Show in Finder, Remove).
//!
//! "When it goes" follows the daemon's cleanup (`ot_chat::automation_worktrees::cleanup_automation`):
//! after a run settles, the automation's worktrees beyond its newest `keep_worktrees`, or older than
//! `keep_days`, are removed unless they hold work no remote has. So a clean one goes after as many
//! more runs as it has places left, and one with work in it stays until the user removes it.

use ot_client::domain::{AutomationDraft, Workspace};
use ot_client::{AutomationWorktree, AutomationWorktreeState};

use crate::app::Intent;
use crate::automation_worktrees::{
    AutomationWorktreeInput, AutomationWorktreeRowView, AutomationWorktrees,
};
use crate::automations::relative_time;
use crate::common::{OFFLINE_REASON, Tone};
use crate::route_toolbar::ToolbarActionView;

use super::AutomationDetailInput;

const DAY_MS: i64 = 86_400_000;

/// The Worktrees tab, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationWorktreesTabView {
    /// "Keeps the newest 5 clean worktrees, none older than 30 days. One with uncommitted or
    /// unpushed work stays until you remove it."; empty for an automation that runs in a checkout.
    pub keep_rule: String,
    /// "3 worktrees · 120 MB"; `None` while there are none.
    pub summary: Option<String>,
    /// Removes every clean one; one with work in it stays (it needs its own confirm).
    pub remove_all: ToolbarActionView,
    /// Shown instead of the table: loading, offline, none yet, or an automation that runs in a
    /// checkout and so makes no worktrees.
    pub empty_message: Option<String>,
    pub loading: bool,
    /// What the last removal did.
    pub notice: Option<String>,
    pub error: Option<String>,
    pub rows: Vec<AutomationDetailWorktreeRowView>,
    /// The removal being confirmed, for the dialog.
    pub confirm: Option<AutomationWorktreeConfirmView>,
}

/// One worktree of the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDetailWorktreeRowView {
    /// The branch (`title`), path, run status, changes (`state_label`, `state_tone`), size and
    /// the run's chat, as Settings shows them.
    pub worktree: AutomationWorktreeRowView,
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
pub struct AutomationWorktreeConfirmView {
    pub checkout_id: String,
    /// "Remove automation/nightly/3?"
    pub title: String,
    /// What removing it would lose.
    pub message: String,
    /// "Remove anyway": the only removal that forces.
    pub confirm: ToolbarActionView,
    pub cancel: ToolbarActionView,
}

fn input(input: AutomationWorktreeInput) -> Intent {
    Intent::AutomationDetail {
        input: AutomationDetailInput::Worktrees { input },
    }
}

/// The tab for `list`, under `draft`'s keep rule (`None` while the automation loads).
pub(super) fn tab_view(
    list: &AutomationWorktrees,
    draft: Option<&AutomationDraft>,
    online: bool,
    now: i64,
) -> AutomationWorktreesTabView {
    let view = list.view();
    let in_checkout = draft.is_some_and(|d| matches!(d.workspace, Workspace::Checkout { .. }));
    let rows = list.rows();
    let empty_message = view.empty_message.as_ref().map(|message| {
        if online && rows.is_empty() && list.is_loaded() {
            if in_checkout {
                "This automation runs in an existing checkout, so its runs leave no worktrees."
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
        ToolbarActionView::new("Remove all", input(AutomationWorktreeInput::RemoveClean));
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
    let table: Vec<AutomationDetailWorktreeRowView> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let worktree = list.row_view(row, view.can_act);
            let (removal_label, removal_tone) = removal(row, index, draft, now);
            AutomationDetailWorktreeRowView {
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
            .map(|row| AutomationWorktreeConfirmView {
                checkout_id: row.worktree.checkout_id.clone(),
                title: format!("Remove {}?", row.worktree.title),
                message: row.worktree.confirm_message.clone().unwrap_or_default(),
                confirm: ToolbarActionView::new(
                    row.worktree.confirm_label.clone(),
                    input(AutomationWorktreeInput::Confirm {
                        checkout_id: row.worktree.checkout_id.clone(),
                    }),
                ),
                cancel: ToolbarActionView::new(
                    "Cancel",
                    input(AutomationWorktreeInput::CancelConfirm),
                ),
            });
    AutomationWorktreesTabView {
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

/// When the daemon's cleanup will take it, from its place among the automation's worktrees
/// (`index`, newest first) and its run's age.
fn removal(
    row: &AutomationWorktree,
    index: usize,
    draft: Option<&AutomationDraft>,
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
    row: &AutomationWorktree,
    worktree: &AutomationWorktreeRowView,
    online: bool,
) -> Vec<ToolbarActionView> {
    let id = worktree.checkout_id.clone();
    let gone = (row.state == AutomationWorktreeState::Missing).then_some("Its folder is gone.");
    let terminal = ToolbarActionView::new(
        "Open in terminal",
        Intent::AutomationDetail {
            input: AutomationDetailInput::OpenWorktreeTerminal {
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
        Intent::AutomationDetail {
            input: AutomationDetailInput::RevealWorktree {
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
        input(AutomationWorktreeInput::Remove { checkout_id: id }),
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
