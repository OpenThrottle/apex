//! The way to a daemon on this computer: its Unix socket, or on Windows the named pipe that stands
//! for the socket path.

use std::io;
use std::path::Path;

/// Connect to the daemon serving `socket`.
#[cfg(unix)]
pub(crate) async fn connect(socket: &Path) -> io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(socket).await
}

/// Connect to the daemon serving `socket`. It fails when the pipe is another user's: unlike a file
/// in the user's own folder, a pipe's name can be taken by anyone.
#[cfg(windows)]
pub(crate) async fn connect(
    socket: &Path,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    ot_platform::windows::pipe::connect(socket).await
}
