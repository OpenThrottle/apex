//! Wire types for `chat.changes` and the per-repository Git actions of a chat (OT plan a2a61f62,
//! decisions 6, 10, 12 and 13): what a chat changed, one group per repository checkout, and the
//! outcome of committing, pushing and opening a pull request for each.

use std::collections::BTreeMap;

use ot_domain::{ChatPullRequest, ChatTurnId, CheckoutId, RepositoryId};
use serde::{Deserialize, Serialize};

/// What a chat's changes are measured against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangesBase {
    /// Everything uncommitted: the working tree against `HEAD`.
    Head,
    /// Everything on the branch: the working tree against the merge base with the repository's
    /// default branch. The default.
    #[default]
    MergeBase,
    /// What one turn changed: its start snapshot against its end snapshot, or against the working
    /// tree while the turn is still running. A turn whose snapshot is no longer kept shows no
    /// files and a [`RepoDiff::note`]. Review marks display but are not recorded for it.
    #[serde(rename_all = "camelCase")]
    Turn { turn_id: ChatTurnId },
}

/// Which history `chat.commits` listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommitsScope {
    /// The branch's own commits: those after its merge base with the default branch.
    Branch,
    /// The newest commits of the checkout's `HEAD`: it is on the default branch.
    History,
}

/// One commit of [`ChatCommits`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCommit {
    pub sha: String,
    pub subject: String,
    /// Seconds since the epoch.
    pub committed_at: i64,
}

/// A checkout's commits (`chat.commits`), newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCommits {
    pub scope: CommitsScope,
    /// The default branch the scope was measured against.
    pub default_branch: String,
    pub commits: Vec<ChatCommit>,
}

/// A chat's changes: one group per target checkout, in target order, each followed by one group per
/// checked-out submodule inside it (a submodule is a repository of its own: decision 6).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatChanges {
    pub groups: Vec<RepoChanges>,
    /// The chat's turns that still have a snapshot, newest first: the ones
    /// [`ChangesBase::Turn`] can diff.
    #[serde(default)]
    pub snapshot_turns: Vec<ChatTurnId>,
}

/// One checkout's changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoChanges {
    /// The repository the group belongs to; a submodule with no checkout of its own registered
    /// carries its parent's.
    pub repository_id: RepositoryId,
    /// The group's checkout, and the id every action takes. `None` for a submodule that is not
    /// registered as a checkout: it is shown but has no actions.
    #[serde(default)]
    pub checkout_id: Option<CheckoutId>,
    /// The working tree's path.
    pub path: String,
    /// The repository's name (a submodule's folder name when it is not registered).
    pub name: String,
    /// The branch checked out; none when `HEAD` is detached.
    #[serde(default)]
    pub branch: Option<String>,
    /// The upstream the branch tracks (`origin/feature`), when it has one.
    #[serde(default)]
    pub upstream: Option<String>,
    /// Commits on the branch the upstream lacks.
    pub ahead: u32,
    /// Commits on the upstream the branch lacks.
    pub behind: u32,
    /// The group is a submodule of another group.
    pub is_submodule: bool,
    /// For a submodule, the checkout of the group that contains it.
    #[serde(default)]
    pub parent_checkout_id: Option<CheckoutId>,
    pub diff: RepoDiff,
    /// The chat's pull request in this repository, when it has one.
    #[serde(default)]
    pub pull_request: Option<ChatPullRequest>,
    /// Why git could not be asked about this group (`diff` is empty then).
    #[serde(default)]
    pub error: Option<String>,
}

/// How a path changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

/// What a diff line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// One line of a hunk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// Without the `+`, `-` or space marker and without its newline.
    pub text: String,
    /// git marked the line "\ No newline at end of file".
    pub no_newline_at_eof: bool,
}

/// One `@@` block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// The whole `@@ -a,b +c,d @@ section` line.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// One changed file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    /// Relative to the repository root.
    pub path: String,
    /// For a rename or copy, where it came from.
    #[serde(default)]
    pub original_path: Option<String>,
    pub kind: FileChangeKind,
    /// Binary content: no hunks.
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunk>,
    /// The path is a submodule; its hunks are the pointer move.
    pub submodule: bool,
    /// A fingerprint of this file's diff ([`FileDiff::compute_fingerprint`]), set by the daemon:
    /// the version of the file a "looked at" mark is made at. Empty from a daemon that predates it.
    #[serde(default)]
    pub fingerprint: String,
    /// The user has looked at this version of the file: a mark exists and its fingerprint is this
    /// one. A file that changed since its mark is not looked at.
    #[serde(default)]
    pub looked_at: bool,
}

impl FileDiff {
    /// The fingerprint of this file's diff: a hash of its path, how it changed and every hunk line,
    /// so any change to the file's content in the diff changes it. Not of `fingerprint` and
    /// `looked_at` themselves. 32 hex digits.
    #[must_use]
    pub fn compute_fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let mut part = |bytes: &[u8]| {
            // Length-prefixed, so two parts never run together.
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        part(self.path.as_bytes());
        part(self.original_path.as_deref().unwrap_or_default().as_bytes());
        part(format!("{:?}", self.kind).as_bytes());
        part(&[u8::from(self.binary), u8::from(self.submodule)]);
        part(&self.additions.to_le_bytes());
        part(&self.deletions.to_le_bytes());
        for hunk in &self.hunks {
            part(hunk.header.as_bytes());
            for line in &hunk.lines {
                let marker = match line.kind {
                    DiffLineKind::Context => b' ',
                    DiffLineKind::Added => b'+',
                    DiffLineKind::Removed => b'-',
                };
                part(&[marker, u8::from(line.no_newline_at_eof)]);
                part(line.text.as_bytes());
            }
        }
        let digest = hash.finalize();
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// A checkout's diff against a base.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoDiff {
    /// What was compared against: `HEAD`, or a commit sha.
    pub base_ref: String,
    pub files: Vec<FileDiff>,
    /// Hunks or file content were left out for size.
    pub truncated: bool,
    /// Why the asked-for base could not be used, when it could not.
    #[serde(default)]
    pub note: Option<String>,
}

/// The steps of a repository's Git action, to say which one failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GitActionStep {
    Commit,
    Push,
    PullRequest,
    /// Linking the chat's other pull requests into this one's body.
    Link,
}

/// A step that failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitActionError {
    pub step: GitActionStep,
    pub message: String,
}

/// A commit an action made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommittedChange {
    pub sha: String,
    pub subject: String,
}

/// A push that was not made because it would run hooks of the repository and the thread is below
/// full access (OT plan 01a29438). Repeat the call with `confirmHooks` to run them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushConfirmation {
    pub repository_name: String,
    /// The hooks the push would run (`pre-push`), never empty.
    pub hooks: Vec<String>,
}

/// What `chat.commit`, `chat.push`, `chat.openPullRequest` and each entry of `chat.shipAll` did to
/// one checkout. A step that did not run, or did not fail, leaves its field empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoActionResult {
    pub checkout_id: CheckoutId,
    pub repository_id: RepositoryId,
    #[serde(default)]
    pub committed: Option<CommittedChange>,
    /// A push happened (it is false when the branch was already up to date).
    pub pushed: bool,
    /// Set instead of doing anything when the push needs the user's yes first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_confirmation: Option<Box<PushConfirmation>>,
    #[serde(default)]
    pub pull_request: Option<ChatPullRequest>,
    /// The step that failed, which ended the action for this checkout.
    #[serde(default)]
    pub error: Option<GitActionError>,
    /// Things that went wrong without failing the action.
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl RepoActionResult {
    /// A result with nothing done yet.
    #[must_use]
    pub const fn new(checkout_id: CheckoutId, repository_id: RepositoryId) -> Self {
        Self {
            checkout_id,
            repository_id,
            committed: None,
            pushed: false,
            needs_confirmation: None,
            pull_request: None,
            error: None,
            warnings: Vec::new(),
        }
    }
}

/// `chat.shipAll`'s optional commit messages, by checkout.
pub type ShipMessages = BTreeMap<CheckoutId, String>;
