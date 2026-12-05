//! Project actions' terminals (plan 69db36ec) and shell terminals (plan 74423800): the wire types
//! of `actions.run` and `terminals.*`.
//!
//! A terminal is a command, or an interactive login shell, under a pseudo-terminal that the daemon
//! owns, so it survives a client closing. Bytes (output and input) travel as base64 strings ([`Base64Bytes`]).

use ot_domain::{CheckoutId, ProjectActionId, UnixMillis};
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// The identity of a terminal (a UUID string the daemon makes).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub String);

impl std::fmt::Display for TerminalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a terminal's process ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum TerminalExit {
    /// It exited with this code.
    Code(i32),
    /// A signal ended it, named as the OS names it ("Terminated", "Killed").
    Signal(String),
}

impl TerminalExit {
    /// Whether it exited with code 0.
    #[must_use]
    pub fn success(&self) -> bool {
        *self == Self::Code(0)
    }
}

/// Whether a terminal's process is still alive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum TerminalStatus {
    Running,
    Exited { exit: TerminalExit },
}

/// What a terminal runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalKind {
    /// A project action's command (`actions.run`).
    #[default]
    Action,
    /// The user's interactive login shell (`terminals.open`).
    Shell,
}

/// The most shell terminals that may run at once; `terminals.open` refuses one more.
pub const MAX_RUNNING_SHELLS: usize = 10;

/// A terminal as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub id: TerminalId,
    /// What it runs.
    #[serde(default)]
    pub kind: TerminalKind,
    /// The tab's title, fixed when it started: the action's name, or `<shell> · <folder>` for a
    /// shell (`zsh · apex`).
    #[serde(default)]
    pub title: String,
    /// The action it runs; null for a shell.
    pub action_id: Option<ProjectActionId>,
    /// The checkout it runs in; null for a shell opened in the home folder.
    pub checkout_id: Option<CheckoutId>,
    /// The command line as it ran (the action's command when it started), or the shell's path.
    pub command: String,
    /// The working directory (the checkout's path, or the home folder).
    pub cwd: String,
    pub started_at: UnixMillis,
    pub status: TerminalStatus,
    /// Something is running (plan a80e5bd0): a project action while it runs, a shell only while a
    /// foreground job other than the shell holds it. The UIs pulse a dot for it; an idle shell is
    /// "Open". Always false once it exited.
    #[serde(default)]
    pub busy: bool,
}

/// One item of `terminals.subscribeOutput`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalOutput {
    /// The scrollback so far. Always the first item, and it arrives again if the client fell
    /// behind. `start` is the offset of `data[0]` in everything the terminal has printed (plan
    /// a80e5bd0): a client that holds the bytes before `start + data.len()` adds only the rest and
    /// otherwise replaces what it holds. A daemon that says nothing leaves it `None`: replace.
    Snapshot {
        data: Base64Bytes,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    /// Raw bytes after the snapshot, in order.
    Data { data: Base64Bytes },
    /// The process ended. The last item; the stream closes after it.
    Exited { exit: TerminalExit },
}

/// One item of `terminals.subscribe`: a terminal started, ended, was dismissed or flipped between
/// busy and idle. Starts from now:
/// `terminals.list` first, then subscribe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalEvent {
    /// A terminal started (a run, an open, or a restart).
    Started { terminal: TerminalSummary },
    /// Its process ended; it stays listed until dismissed or replaced.
    Exited { id: TerminalId, exit: TerminalExit },
    /// It was stopped and removed, a new run replaced it, or its shell exited with status 0.
    Dismissed { id: TerminalId },
    /// A running terminal became busy or idle (plan a80e5bd0); sent only when it flips.
    Busy { id: TerminalId, busy: bool },
}
