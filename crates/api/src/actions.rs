//! Project actions' terminals (plan 69db36ec): the wire types of `actions.run` and `terminals.*`.
//!
//! A terminal is a command under a pseudo-terminal that the daemon owns, so it survives a client
//! closing. Bytes (output and input) travel as base64 strings ([`Base64Bytes`]).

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

/// A terminal as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub id: TerminalId,
    /// The action it runs. Null when its key does not name one (it never is, today).
    pub action_id: Option<ProjectActionId>,
    /// The checkout it runs in.
    pub checkout_id: Option<CheckoutId>,
    /// The command line as it ran (the action's command when it started).
    pub command: String,
    /// The working directory (the checkout's path).
    pub cwd: String,
    pub started_at: UnixMillis,
    pub status: TerminalStatus,
}

/// One item of `terminals.subscribeOutput`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalOutput {
    /// The scrollback so far. Always the first item; it replaces anything the client already
    /// holds, and arrives again if the client fell behind.
    Snapshot { data: Base64Bytes },
    /// Raw bytes after the snapshot, in order.
    Data { data: Base64Bytes },
    /// The process ended. The last item; the stream closes after it.
    Exited { exit: TerminalExit },
}

/// One item of `terminals.subscribe`: a terminal started, ended or was dismissed. Starts from now:
/// `terminals.list` first, then subscribe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalEvent {
    /// A terminal started (a run, or a restart).
    Started { terminal: TerminalSummary },
    /// Its process ended; it stays listed until dismissed or replaced.
    Exited { id: TerminalId, exit: TerminalExit },
    /// It was stopped and removed, or a new run replaced it.
    Dismissed { id: TerminalId },
}
