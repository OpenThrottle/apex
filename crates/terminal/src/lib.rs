//! Daemon-hosted PTY terminals (plan 69db36ec): a login shell running one command, or an
//! interactive login shell (plan 74423800), under a pseudo-terminal, with bounded scrollback, a
//! replay-then-live attach and a registry of running and finished terminals.
//!
//! A leaf crate: it depends on no internal crate and reads no configuration. The caller builds the
//! full environment ([`TerminalSpec::env`]) and the crate hands it to the shell untouched.
//!
//! - [`Scrollback`]: raw bytes bounded by lines and bytes ([`Limits`]).
//! - [`Terminal`]: one spawned command. [`Terminal::attach`] returns the history and a receiver of
//!   later chunks atomically, so a reader sees no gap and no duplicate. A receiver that falls too far
//!   behind gets `RecvError::Lagged`; the caller re-attaches for a fresh snapshot.
//! - [`TerminalRegistry`]: terminals by id, each with a caller-supplied opaque key. Finished terminals
//!   are kept until dismissed or replaced, up to a cap.
//!
//! Spawning and the registry's `start` need a running tokio runtime (the PTY reader and the child
//! waiter are blocking threads from `spawn_blocking`).

mod error;
mod pty;
mod registry;
mod scrollback;

pub use error::TerminalError;
pub use pty::{Attach, ExitStatus, Launch, Terminal, TerminalId, TerminalSpec, TerminalState};
pub use registry::{RegistryConfig, TerminalInfo, TerminalRegistry};
pub use scrollback::{Limits, Scrollback};
