//! Wire types for `chat.rewindPreview` and `chat.rewind` (OT plan a2a61f62, decisions 16 to 19):
//! putting every repository of a chat back to the state a turn started from.

use ot_domain::{ChatTurnId, CheckoutId, RepositoryId};
use serde::{Deserialize, Serialize};

/// What a rewind to one turn would do to each repository, and whether it may run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindPreview {
    /// The turn the chat would be put back to: the state before it ran.
    pub turn_id: ChatTurnId,
    /// One entry per repository the turn captured, a repository before the submodules in it.
    pub repos: Vec<RewindRepo>,
    /// Why a rewind cannot run now: a turn of the chat is queued or running, the turn has no
    /// snapshots, or a repository is on another branch than its snapshot. `None` when it can
    /// (it may still need the confirmations).
    #[serde(default)]
    pub blocked: Option<String>,
    /// Something to tell the user before they confirm: the remote is never changed, so a later
    /// `chat.push` of a repository whose remote branch has the dropped commits is rejected as a
    /// non-fast-forward.
    #[serde(default)]
    pub note: Option<String>,
}

/// One repository in a rewind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindRepo {
    /// The registered checkout; `None` for a submodule that is not registered.
    #[serde(default)]
    pub checkout_id: Option<CheckoutId>,
    pub repository_id: RepositoryId,
    /// The working tree's path.
    pub path: String,
    pub name: String,
    /// A primary checkout (decision 19): a rewind there needs `confirm.primaryCheckouts`.
    pub is_primary_checkout: bool,
    /// The snapshot is still in the repository. Without it the repository cannot be restored.
    pub has_snapshot: bool,
    /// Files that differ between the working tree now (untracked ones included) and the snapshot.
    pub files_changed: u32,
    /// Commits on the branch after the snapshot's `HEAD`, which the rewind drops from the branch.
    pub commits_dropped: u32,
    /// Every dropped commit exists only here: no remote-tracking ref has any of them.
    pub unpushed_only: bool,
    /// The branch's upstream (as last fetched; nothing is fetched) holds commits the rewind would
    /// drop (decision 18): needs `confirm.dropPushedCommits`.
    pub remote_has_dropped_commits: bool,
    /// Primary checkouts only (decision 19): paths changed since the snapshot that the chat's
    /// later snapshots do not account for. Best effort: the files that differ between the chat's
    /// newest snapshot of this repository and the working tree now.
    #[serde(default)]
    pub outside_changes: Vec<String>,
    /// Why this repository cannot be restored: no snapshot, another branch, git failing.
    #[serde(default)]
    pub problem: Option<String>,
}

/// What the user agreed to for a rewind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindConfirm {
    /// Drop commits that a remote branch holds (the remote is not changed, never force-pushed).
    #[serde(default)]
    pub drop_pushed_commits: bool,
    /// Rewind primary checkouts, with the changes made there outside the chat.
    #[serde(default)]
    pub primary_checkouts: bool,
}

/// One repository after a rewind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewoundRepo {
    pub path: String,
    /// Its files and `HEAD` are the snapshot's now.
    pub restored: bool,
    /// Why not: the failure, or that it was restored and put back because another repository
    /// failed.
    #[serde(default)]
    pub error: Option<String>,
}

/// The outcome of `chat.rewind`. All or none: either every repository was restored (`applied`)
/// or every one is as it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindResult {
    pub repos: Vec<RewoundRepo>,
    /// The marker turn added to the transcript. It is also the id to rewind to in order to undo
    /// this rewind: its snapshots are the state just before. `None` when nothing was applied.
    #[serde(default)]
    pub marker_turn_id: Option<ChatTurnId>,
    /// Every repository was restored.
    pub applied: bool,
    /// A repository failed, and putting the others back failed too: some repositories are in the
    /// rewound state and some are not. The safety snapshots were kept (`message` names them).
    pub undo_failed: bool,
    /// What went wrong, in a sentence, when `applied` is false.
    #[serde(default)]
    pub message: Option<String>,
}
