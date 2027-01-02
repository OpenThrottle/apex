//! The named pipe that stands for the socket path: no file is made there.

use std::io;
use std::path::Path;

use ot_platform::windows::pipe;
use tokio::net::windows::named_pipe::NamedPipeServer;

use crate::serve::ServeError;

/// The served pipe.
pub(crate) struct LocalListener(pipe::Listener);

impl LocalListener {
    /// Serve the pipe of `path`, for the current user only. It fails when any program has the name.
    pub(crate) fn bind(path: &Path) -> io::Result<(Self, OwnedSocket)> {
        Ok((Self(pipe::Listener::bind(path)?), OwnedSocket(())))
    }

    pub(crate) async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        self.0.accept().await
    }
}

/// Fail when another otd serves `path`. A pipe goes with the process that made it, however that
/// ended, so there is never a stale one to clear.
pub fn clear_stale_socket(path: &Path) -> Result<(), ServeError> {
    let name = || path.display().to_string();
    match pipe::is_served(path) {
        Ok(false) => Ok(()),
        Ok(true) => Err(ServeError::SocketInUse(name())),
        Err(err) => Err(ServeError::SocketPath(name(), err)),
    }
}

/// The pipe one daemon serves, which needs no removing.
#[derive(Debug, Clone)]
pub struct OwnedSocket(());

impl OwnedSocket {
    /// Always `false`: there is no file to remove.
    pub fn remove_if_ours(&self) -> bool {
        false
    }
}
