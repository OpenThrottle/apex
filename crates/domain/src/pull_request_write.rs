//! Writes to a pull request and what each forge can do (plan 01a2a1b0): a conversation comment,
//! a review with a batch of line comments, a reply to a review thread, a merge with the commit
//! message the caller chose, auto-merge, close and reopen. The forge adapters in `ot-issues` carry
//! them out; the types live here so the API and the apps share them.

use serde::{Deserialize, Serialize};

/// How a pull request is merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

/// A review's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewVerdict {
    Comment,
    Approve,
    RequestChanges,
}

/// Which side of a diff a line comment is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewLineSide {
    /// The new file (an added or unchanged line).
    Right,
    /// The old file (a removed line).
    Left,
}

/// One comment on a line of a diff, sent with a review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewLineComment {
    pub path: String,
    pub line: u32,
    pub side: ReviewLineSide,
    pub body: String,
}

/// A review: a verdict, an overall comment and a batch of line comments sent together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSubmission {
    pub verdict: ReviewVerdict,
    pub body: String,
    pub comments: Vec<ReviewLineComment>,
    /// The head commit the comments were written against, so a push in between is noticed.
    pub head_sha: Option<String>,
}

/// A merge, or the merge auto-merge will make: the method and the commit message, which the
/// forge never composes itself. A rebase makes no commit of its own, so it carries no message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
    pub method: MergeMethod,
    pub title: String,
    pub body: String,
    /// Refuse when the head moved on from this commit.
    pub head_sha: Option<String>,
}

impl MergeRequest {
    /// The commit message as one text: title, a blank line, body.
    #[must_use]
    pub fn message(&self) -> String {
        if self.body.trim().is_empty() {
            self.title.clone()
        } else {
            format!("{}\n\n{}", self.title, self.body)
        }
    }
}

/// One write to a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PullRequestWrite {
    Comment {
        body: String,
    },
    Review(ReviewSubmission),
    ReplyToThread {
        thread_id: String,
        body: String,
    },
    ResolveThread {
        thread_id: String,
    },
    UnresolveThread {
        thread_id: String,
    },
    Merge(MergeRequest),
    EnableAutoMerge(MergeRequest),
    DisableAutoMerge,
    Close,
    Reopen,
    /// Approve the workflow runs a fork's pull request left waiting for a maintainer's approval
    /// (GitHub): every run on `head_sha` that awaits it starts.
    ApproveWorkflowRuns {
        head_sha: String,
    },
}

/// The kinds of write a forge may support.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteKind {
    Comment,
    Review,
    ReplyToThread,
    ResolveThread,
    Merge,
    AutoMerge,
    Close,
    Reopen,
    ApproveRuns,
}

impl PullRequestWrite {
    #[must_use]
    pub fn kind(&self) -> WriteKind {
        match self {
            Self::Comment { .. } => WriteKind::Comment,
            Self::Review(_) => WriteKind::Review,
            Self::ReplyToThread { .. } => WriteKind::ReplyToThread,
            Self::ResolveThread { .. } | Self::UnresolveThread { .. } => WriteKind::ResolveThread,
            Self::Merge(_) => WriteKind::Merge,
            Self::EnableAutoMerge(_) | Self::DisableAutoMerge => WriteKind::AutoMerge,
            Self::Close => WriteKind::Close,
            Self::Reopen => WriteKind::Reopen,
            Self::ApproveWorkflowRuns { .. } => WriteKind::ApproveRuns,
        }
    }
}

/// Whether a forge can do one kind of write; when it cannot, why, in words for the disabled
/// control.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "camelCase")]
pub enum Capability {
    Supported,
    Unsupported(String),
}

impl Capability {
    #[must_use]
    pub fn is_supported(&self) -> bool {
        matches!(self, Self::Supported)
    }

    #[must_use]
    pub fn unsupported(reason: &str) -> Self {
        Self::Unsupported(reason.to_owned())
    }
}

/// What one forge can write to a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCapabilities {
    pub comment: Capability,
    pub review: Capability,
    /// The verdicts a review may carry.
    pub review_verdicts: Vec<ReviewVerdict>,
    pub reply_to_thread: Capability,
    pub resolve_thread: Capability,
    pub merge: Capability,
    /// The methods a merge (and auto-merge) may use.
    pub merge_methods: Vec<MergeMethod>,
    pub auto_merge: Capability,
    pub close: Capability,
    pub reopen: Capability,
    /// Open a revert pull request for a merged one (GitHub only).
    pub revert: Capability,
    /// Approve a fork pull request's waiting workflow runs (GitHub only).
    pub approve_runs: Capability,
}

impl PullRequestCapabilities {
    /// Whether `kind` is supported, or why not.
    #[must_use]
    pub fn of(&self, kind: WriteKind) -> &Capability {
        match kind {
            WriteKind::Comment => &self.comment,
            WriteKind::Review => &self.review,
            WriteKind::ReplyToThread => &self.reply_to_thread,
            WriteKind::ResolveThread => &self.resolve_thread,
            WriteKind::Merge => &self.merge,
            WriteKind::AutoMerge => &self.auto_merge,
            WriteKind::Close => &self.close,
            WriteKind::Reopen => &self.reopen,
            WriteKind::ApproveRuns => &self.approve_runs,
        }
    }
}

/// The pull request a revert opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertedPullRequest {
    pub number: u64,
    pub url: String,
}

/// Whether this machine can reach a repository's forge with a sign-in (`pullRequests.access`).
/// A UI that finds it cannot routes the pull request through a linked machine that can.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeAccess {
    /// A sign-in for the forge is held here (or the failure was something else).
    pub signed_in: bool,
    /// When not signed in: what to do about it.
    pub hint: Option<String>,
}
