//! Wire types for keeping a repository's default branch up to date (`repository.pullStatus`,
//! `repository.pullNow`, OT plan 01a2bf4f, decision 15).

use ot_domain::{RepositoryId, UnixMillis};
use serde::{Deserialize, Serialize};

/// How a pull ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullOutcome {
    /// The checkout was fast-forwarded.
    Updated,
    /// The upstream had nothing new.
    UpToDate,
    /// The checkout was left alone; `reason` says why.
    Skipped,
    /// The fetch or the fast-forward failed; `reason` says why.
    Failed,
}

impl PullOutcome {
    pub const ALL: [Self; 4] = [Self::Updated, Self::UpToDate, Self::Skipped, Self::Failed];

    /// The stored and wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::UpToDate => "upToDate",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// What the last pull of a repository's primary checkout did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullResult {
    pub outcome: PullOutcome,
    /// How many commits the branch moved forward, when it was updated.
    pub commits: u32,
    /// Why it was skipped or failed, a phrase to follow a colon ("local changes").
    pub reason: Option<String>,
    pub at: UnixMillis,
}

/// What `repository.pullStatus` and `repository.pullNow` return.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPullStatus {
    pub repository_id: RepositoryId,
    /// `sourceControl.autoPull`, resolved for the repository.
    pub automatic: bool,
    /// A pull is under way or waiting for its turn. A `repository.changed` event says when one
    /// that was asked for ends.
    pub running: bool,
    /// `None` before the first one.
    pub last: Option<PullResult>,
    /// After a failure: automatic pulls leave the repository alone until then.
    pub retry_at: Option<UnixMillis>,
}
