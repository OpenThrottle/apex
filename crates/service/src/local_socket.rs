//! Where local clients reach `otd`: a Unix socket, or a named pipe on Windows, that only its owner
//! may open.
//!
//! The socket's mode, or the pipe's access list, is the only authentication there (a connection is
//! trusted as the local user), so a transport must keep other users out by itself.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::LocalListener;
#[cfg(unix)]
pub use unix::{OwnedSocket, clear_stale_socket};
#[cfg(windows)]
pub(crate) use windows::LocalListener;
#[cfg(windows)]
pub use windows::{OwnedSocket, clear_stale_socket};
