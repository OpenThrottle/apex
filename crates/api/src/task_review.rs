//! Wire types for reviewing one task's work: `task.changes` and `taskReview.*` (plan 01a263bd).

use ot_domain::{TaskReviewComment, TaskReviewRound, UnixMillis};
use serde::{Deserialize, Serialize};

use crate::RepoDiff;

/// One commit of a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCommit {
    /// The full sha.
    pub sha: String,
    /// The first line of its message.
    pub subject: String,
    /// When it was committed.
    pub at: UnixMillis,
}

/// `task.changes`: a task's commits, newest first, and one commit's diff against its parent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskChanges {
    pub commits: Vec<TaskCommit>,
    /// The commit `diff` is of; none when the task has no commits.
    #[serde(default)]
    pub sha: Option<String>,
    pub diff: RepoDiff,
}

/// `taskReview.get`: a task's review comments and its rounds, oldest first. Comments with no
/// `roundId` are drafts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReview {
    pub comments: Vec<TaskReviewComment>,
    #[serde(default)]
    pub rounds: Vec<TaskReviewRound>,
    /// Why the drafts cannot be sent now; none when `taskReview.send` would take them.
    #[serde(default)]
    pub send_refusal: Option<String>,
}
