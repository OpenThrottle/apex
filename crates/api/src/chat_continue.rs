//! Continue on another machine (OT plan 01a2a1cb, R13): an idle thread packed on one daemon,
//! sent over the R11 link and unpacked on the other.
//!
//! A pack is one stream of four sections, in this order: the thread's history (JSON), a `git
//! bundle` of its commits since the merge-base, a binary patch of its uncommitted changes, and a
//! tar of its folder. The manifest says how long each is, so the receiving daemon can refuse
//! before any byte is sent. Nothing in it is a secret: no Keychain value, MCP token or tracker
//! key is ever read.

use ot_domain::{Chat, ChatAccess, ChatId, UnixMillis};
use serde::{Deserialize, Serialize};

/// The most one chunk of a pack carries, decoded.
pub const PACK_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// The most a pack may hold: a folder (or a thread's whole pack) above it is refused with its
/// size. 500 MB.
pub const MAX_PACK_BYTES: u64 = 500 * 1000 * 1000;

/// What the pack carries besides the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackKind {
    /// One repository's worktree: commits as a bundle, uncommitted changes as a patch.
    Git,
    /// A folder that belongs to no project, as a tar.
    Folder,
    /// A thread with no folder: its history alone.
    History,
}

/// The repository a git pack belongs to, found on the other side by its remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackRepository {
    pub name: String,
    /// The normalized remote URL.
    pub remote_url: String,
    pub default_branch: Option<String>,
}

/// The head of a pack: what it is and how long each section is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueManifest {
    pub kind: PackKind,
    /// The sending daemon's environment name.
    pub source_environment: String,
    pub source_chat_id: ChatId,
    pub title: String,
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: ChatAccess,
    /// Set for a git pack.
    #[serde(default)]
    pub repository: Option<PackRepository>,
    /// The branch the thread was on; none when its head was detached.
    #[serde(default)]
    pub branch: Option<String>,
    /// The commit the bundle starts after, which the receiver must already have.
    #[serde(default)]
    pub merge_base: Option<String>,
    /// The thread's head commit.
    #[serde(default)]
    pub head: Option<String>,
    /// For a folder pack, the folder's name.
    #[serde(default)]
    pub folder_name: Option<String>,
    pub history_bytes: u64,
    pub bundle_bytes: u64,
    pub patch_bytes: u64,
    pub tar_bytes: u64,
    /// SHA-256 of the whole stream, hex.
    pub sha256: String,
}

impl ContinueManifest {
    /// The length of the stream: every section.
    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.history_bytes + self.bundle_bytes + self.patch_bytes + self.tar_bytes
    }
}

/// A thread's settled turns and their events, as a pack carries them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHistory {
    pub turns: Vec<PackTurn>,
    pub events: Vec<PackEvent>,
}

/// One settled turn. Ids, jobs, plan subjects and agent accounts are the sender's own and stay
/// behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackTurn {
    pub seq: i64,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: String,
    pub status: String,
    pub outcome: Option<String>,
    pub cost_usd: Option<f64>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub cancel_requested_at: Option<i64>,
    pub kind: String,
    pub app_sent: bool,
}

/// One stored event of a turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackEvent {
    pub turn_seq: i64,
    pub kind: String,
    pub payload: serde_json::Value,
    pub at: i64,
}

/// Which end of a move a thread is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuationDirection {
    /// This thread came from another environment.
    From,
    /// This thread was moved to another environment and is read-only here.
    To,
}

impl ContinuationDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::To => "to",
        }
    }
}

/// Where a thread was moved to, or came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatContinuation {
    pub chat_id: ChatId,
    pub direction: ContinuationDirection,
    /// The linked machine's name on the daemon that holds this row.
    pub machine: String,
    /// The other environment's display name.
    pub environment: String,
    /// The thread's id over there (or over here, for a thread that came from there).
    pub other_chat_id: ChatId,
    pub at: UnixMillis,
}

/// What `chat.receiveFinish` made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedChat {
    pub chat: Chat,
    /// The receiving environment's display name.
    pub environment: String,
}

/// What `chat.continueOn` did: the source thread is now read-only, pointing at the new one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueResult {
    pub continuation: ChatContinuation,
    pub new_chat_id: ChatId,
    /// `openthrottle://chat/<id>?machine=<name>`, which opens the new thread.
    pub link: String,
}

/// One linked machine as the "Continue on another machine" picker offers it: whether it answers
/// and, when the thread could not move there, why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueTarget {
    /// The linked machine's name here (what `chat.continueOn` takes).
    pub machine: String,
    /// Its display name, when it answered.
    #[serde(default)]
    pub environment: Option<String>,
    /// It answered within a few seconds.
    pub reachable: bool,
    /// Why the thread cannot go there: the machine does not answer, lacks the repository, the
    /// driver, or the access to receive a thread. `None` when it can.
    #[serde(default)]
    pub blocker: Option<String>,
}
