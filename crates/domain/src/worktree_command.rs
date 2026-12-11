//! A repository's own worktree commands (OT plan a2a61f62, decisions 14 and 15): the `create` and
//! `remove` commands and the `setup` and `teardown` command lists of `.openthrottle/worktree.json`,
//! and whether the user has approved each one. Reading the file and running a command is
//! `ot-git`'s; these are the shapes that cross the API.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{RepositoryId, StatusParseError, UnixMillis};

/// Which of a repository's two commands or two command lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeCommandKind {
    /// Makes the worktree, in place of `git worktree add`.
    Create,
    /// Takes the worktree away, in place of `git worktree remove`.
    Remove,
    /// The `setup` list: makes a worktree usable.
    WorktreeSetup,
    /// The `teardown` list: cleans up before a worktree is removed.
    WorktreeTeardown,
}

impl WorktreeCommandKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Remove => "remove",
            Self::WorktreeSetup => "worktreeSetup",
            Self::WorktreeTeardown => "worktreeTeardown",
        }
    }
}

impl fmt::Display for WorktreeCommandKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WorktreeCommandKind {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "create" => Ok(Self::Create),
            "remove" => Ok(Self::Remove),
            "worktreeSetup" => Ok(Self::WorktreeSetup),
            "worktreeTeardown" => Ok(Self::WorktreeTeardown),
            other => Err(StatusParseError::new(other.to_owned())),
        }
    }
}

/// One command or command list of the file, as it reads now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCommand {
    pub kind: WorktreeCommandKind,
    /// The exact text in the file; for a list, its commands in order, one per line.
    pub command: String,
    /// What an approval is keyed on, in lower-case hex: the SHA-256 of `command`, or for a list
    /// the hash of its exact commands (its timeout is not part of it).
    pub hash: String,
    /// Whether the user has approved exactly this for this repository.
    pub approved: bool,
    /// For a list, the minutes it may run: the file's `timeoutMinutes`, or the default.
    /// `None` for `create` and `remove`.
    #[serde(default)]
    pub timeout_minutes: Option<u32>,
}

/// A repository's worktree commands, read from its primary checkout now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCommands {
    pub repository_id: RepositoryId,
    /// `None` when the file has none (or it is unusable: see `warnings`).
    pub create: Option<WorktreeCommand>,
    pub remove: Option<WorktreeCommand>,
    /// The `setup` list; `None` when the file has no commands for it.
    pub setup: Option<WorktreeCommand>,
    /// The `teardown` list, as `setup`.
    pub teardown: Option<WorktreeCommand>,
    /// What was wrong with the file or one of its values.
    pub warnings: Vec<String>,
}

/// The stored approval of one kind for a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCommandApproval {
    pub repository_id: RepositoryId,
    pub kind: WorktreeCommandKind,
    pub command_hash: String,
    /// The text that was approved, for display.
    pub command: String,
    pub approved_at: UnixMillis,
}
