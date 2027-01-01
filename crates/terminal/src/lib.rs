//! Daemon-hosted PTY terminals (plan 69db36ec): a login shell running one command, or an
//! interactive login shell (plan 74423800), under a pseudo-terminal, with a parsed screen and bounded
//! history, a snapshot-then-live attach and a registry of running and finished terminals.
//!
//! It depends on `ot-platform` alone and reads no configuration. The caller builds the
//! full environment ([`TerminalSpec::env`]) and the crate hands it to the shell untouched.
//!
//! - A parsed screen (plan 01a2445b): every chunk is fed to an `alacritty_terminal` state machine
//!   holding the grid and up to [`Limits::max_lines`] lines of history.
//! - [`Scrollback`]: the newest raw bytes, bounded by lines and bytes ([`Limits`]), so a client
//!   that fell a little behind catches up on what it missed instead of redrawing the screen.
//! - [`Terminal`]: one spawned command. [`Terminal::attach`] returns the screen rendered as output
//!   that rebuilds it (or the raw bytes after a given offset, while they are kept), and a receiver of later chunks atomically, so a reader sees no gap and no
//!   duplicate. A receiver that falls too far behind gets `RecvError::Lagged`; the caller
//!   re-attaches for a fresh snapshot.
//! - [`TerminalRegistry`]: terminals by id, each with a caller-supplied opaque key. Finished terminals
//!   are kept until dismissed or replaced, up to a cap.
//! - Local URLs (plan 01a27bad): [`Terminal::local_urls`] lists the dev servers a terminal printed,
//!   found by [`local_urls`] on the parsed screen.
//!
//! Spawning and the registry's `start` need a running tokio runtime (the PTY reader and the child
//! waiter are blocking threads from `spawn_blocking`).

mod error;
mod links;
mod pty;
mod read;
mod registry;
mod screen;
mod scrollback;
mod search;
mod shell;
mod snapshot;
#[cfg(windows)]
mod windows;

pub use error::TerminalError;
pub use links::{MAX_LOCAL_URLS, is_local_url, local_urls};
pub use pty::{
    Attach, Clear, ExitStatus, Foreground, Launch, Terminal, TerminalId, TerminalSpec,
    TerminalState,
};
pub use read::ScreenText;
pub use registry::{RegistryConfig, TerminalInfo, TerminalRegistry};
pub use scrollback::{Limits, Scrollback};
pub use search::{MAX_SEARCH_MATCHES, SearchHit, SearchResult};
pub use shell::{default_shell_args, interactive_shell};
