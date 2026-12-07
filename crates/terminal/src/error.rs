use crate::TerminalId;

/// Why a terminal operation failed.
#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    /// The PTY could not be opened or the shell could not be spawned.
    #[error("could not start the terminal: {0}")]
    Spawn(String),
    /// Reading, writing or resizing the PTY failed.
    #[error("terminal I/O failed: {0}")]
    Io(String),
    /// The terminal has already exited, so it takes no input.
    #[error("the terminal has exited")]
    Exited,
    /// A terminal with this key is still running; focus it instead (`find_running`).
    #[error("a terminal for this key is already running: {0}")]
    AlreadyRunning(TerminalId),
    /// A search query that is not a valid regular expression.
    #[error("invalid search: {0}")]
    InvalidQuery(String),
    /// No terminal has this id.
    #[error("no terminal {0}")]
    NotFound(TerminalId),
}
