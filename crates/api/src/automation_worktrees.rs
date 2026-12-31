//! Wire types of the automation-run worktree methods (plan 9be2c046, D5 and its follow-ups):
//! `automation.worktrees`, `.worktreeSizes`, `.removeWorktrees`, `.removeCleanWorktrees` and
//! `.pruneBranches`.

use ot_domain::{
    AutomationId, AutomationRunId, AutomationRunStatus, CheckoutId, RepositoryId, UnixMillis,
};
use serde::{Deserialize, Serialize};

/// What git says about an automation run's worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomationWorktreeState {
    /// Nothing uncommitted and every commit is on a remote-tracking ref: safe to remove.
    Clean,
    /// Uncommitted changes or untracked files; commits may also be unpushed.
    Dirty,
    /// Clean, but with commits no remote-tracking ref has.
    Unpushed,
    /// The folder is gone (deleted by hand); only the registration and branch remain.
    Missing,
    /// It is not on the run's branch any more (someone switched it), so it is not ours to judge.
    Moved,
    /// Git could not be asked (a corrupt worktree, say); treated like dirty.
    Unknown,
}

impl AutomationWorktreeState {
    /// Whether removing it needs an explicit confirm: there may be work in it that no remote
    /// has.
    #[must_use]
    pub const fn needs_confirm(self) -> bool {
        matches!(
            self,
            Self::Dirty | Self::Unpushed | Self::Moved | Self::Unknown
        )
    }
}

/// One per-run worktree of an automation, as Settings lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationWorktree {
    pub checkout_id: CheckoutId,
    pub path: String,
    pub branch: Option<String>,
    pub repository_id: RepositoryId,
    pub repository_name: String,
    pub automation_id: AutomationId,
    /// The automation's name; `None` once it is hard-deleted.
    pub automation_name: Option<String>,
    /// The newest run that worked in it.
    pub run_id: AutomationRunId,
    pub run_status: AutomationRunStatus,
    pub run_at: UnixMillis,
    /// The chat that run was, to link to it; `None` once it is gone.
    pub chat_id: Option<ot_domain::ChatId>,
    pub state: AutomationWorktreeState,
    /// Uncommitted changes (or untracked files).
    pub dirty: bool,
    /// Commits no remote-tracking ref has.
    pub unpushed: bool,
    /// A run that has not settled is working in it: it cannot be removed.
    pub in_use: bool,
    /// The worktrees of the multi-repository thread this run made, this one included, in the
    /// chat's order (OT plan a2a61f62, decision 8); empty for a run with one worktree. The entry
    /// stands for all of them: `state`, `dirty`, `unpushed` and `in_use` cover every one, and
    /// removing it removes them together or not at all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thread_checkout_ids: Vec<CheckoutId>,
}

/// Sizes are asked for apart from the list: walking a folder can be slow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationWorktreeSize {
    pub checkout_id: CheckoutId,
    /// Bytes counted so far; `None` when the folder is gone.
    pub bytes: Option<u64>,
    /// The walk stopped at its cap: the real size is at least `bytes`.
    pub capped: bool,
}

/// The worktrees automation runs left behind: how many, how big, how many hold work that is not
/// safe anywhere else. What `ot doctor` reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutomationWorktreeSummary {
    pub total: usize,
    /// With uncommitted changes.
    pub dirty: usize,
    /// With commits no remote has.
    pub unpushed: usize,
    pub size_bytes: u64,
    /// Some size was not measured, or the daemon's walk stopped at its cap: `size_bytes` is a
    /// lower bound.
    pub size_is_lower_bound: bool,
}

/// Count the worktrees by state and add up their sizes.
#[must_use]
pub fn summarize_automation_worktrees(
    worktrees: &[AutomationWorktree],
    sizes: &[AutomationWorktreeSize],
) -> AutomationWorktreeSummary {
    let mut summary = AutomationWorktreeSummary {
        total: worktrees.len(),
        dirty: worktrees.iter().filter(|w| w.dirty).count(),
        unpushed: worktrees.iter().filter(|w| w.unpushed).count(),
        ..AutomationWorktreeSummary::default()
    };
    for worktree in worktrees {
        match sizes.iter().find(|s| s.checkout_id == worktree.checkout_id) {
            Some(size) => {
                summary.size_bytes = summary.size_bytes.saturating_add(size.bytes.unwrap_or(0));
                summary.size_is_lower_bound |= size.capped;
            }
            None => summary.size_is_lower_bound = true,
        }
    }
    summary
}

/// Why a worktree was kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptWorktree {
    pub checkout_id: CheckoutId,
    pub path: String,
    /// In a sentence: "has uncommitted changes", "is in use by a run".
    pub reason: String,
}

/// One worktree removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedAutomationWorktree {
    pub checkout_id: CheckoutId,
    pub path: String,
    pub branch: Option<String>,
    /// Its branch was deleted too (merged, or never pushed with nothing beyond its base).
    pub branch_deleted: bool,
}

/// What `automation.removeWorktrees` and `automation.removeCleanWorktrees` did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemoval {
    pub removed: Vec<RemovedAutomationWorktree>,
    pub kept: Vec<KeptWorktree>,
}

/// A branch `automation.pruneBranches` deleted or kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrunedBranch {
    pub repository_id: RepositoryId,
    pub branch: String,
    /// Deleted, or kept with the reason: "has unmerged commits that were pushed".
    pub deleted: bool,
    pub reason: String,
}
