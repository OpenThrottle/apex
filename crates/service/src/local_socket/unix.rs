//! The Unix socket, mode 0600.

use std::io;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use tokio::net::UnixListener;

use crate::serve::ServeError;

/// The bound socket.
pub(crate) struct LocalListener(UnixListener);

impl LocalListener {
    /// Listen on `path`, which must be free ([`clear_stale_socket`]).
    pub(crate) fn bind(path: &Path) -> io::Result<(Self, OwnedSocket)> {
        let listener = UnixListener::bind(path)?;
        // The file permissions are the only authentication on this socket (a connection is
        // trusted as the local user), so only the owner may connect.
        ot_platform::files::set_mode(path, 0o600)?;
        Ok((Self(listener), OwnedSocket::record(path)?))
    }

    pub(crate) async fn accept(&mut self) -> io::Result<tokio::net::UnixStream> {
        self.0.accept().await.map(|(stream, _)| stream)
    }
}

/// Make `path` free to bind, without ever taking a live daemon's socket.
///
/// Missing: nothing to do. A socket that answers a connect: another otd is serving it, so fail.
/// A socket that refuses (left by a crashed daemon): remove it. Anything else (not a socket, or
/// an error such as permission denied): fail, and never delete a file that is not a socket.
pub fn clear_stale_socket(path: &Path) -> Result<(), ServeError> {
    use std::io::ErrorKind;
    let name = || path.display().to_string();
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(ServeError::SocketPath(name(), err)),
    };
    if !meta.file_type().is_socket() {
        return Err(ServeError::SocketPath(
            name(),
            std::io::Error::new(ErrorKind::AlreadyExists, "it exists and is not a socket"),
        ));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(ServeError::SocketInUse(name())),
        Err(err) if err.kind() == ErrorKind::ConnectionRefused => {
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                Err(err) => Err(ServeError::SocketPath(name(), err)),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ServeError::SocketPath(name(), err)),
    }
}

/// The socket file one daemon bound, remembered by device and inode so that on shutdown it
/// removes its own file and never a newer daemon's at the same path.
#[derive(Debug, Clone)]
pub struct OwnedSocket {
    path: PathBuf,
    identity: (u64, u64),
}

impl OwnedSocket {
    fn record(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.to_owned(),
            identity: (meta.dev(), meta.ino()),
        })
    }

    /// Remove the socket file if it is still the one this daemon bound; otherwise leave it.
    /// Returns whether it was removed.
    ///
    /// The stat and the unlink are two calls, so a daemon binding in between could still lose its
    /// socket. That window is microseconds wide and needs a new daemon to bind at the very moment
    /// this one exits; the old unconditional unlink had the whole shutdown as its window.
    pub fn remove_if_ours(&self) -> bool {
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if (meta.dev(), meta.ino()) == self.identity => {
                std::fs::remove_file(&self.path).is_ok()
            }
            Ok(_) => {
                tracing::info!(path = %self.path.display(), "socket was replaced; left in place");
                false
            }
            Err(_) => {
                tracing::info!(path = %self.path.display(), "socket is gone; nothing to remove");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdListener;

    #[test]
    fn a_live_socket_is_kept_and_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.sock");
        let _live = StdListener::bind(&path).expect("bind");
        let err = clear_stale_socket(&path).expect_err("live");
        assert!(matches!(err, ServeError::SocketInUse(_)), "{err}");
        assert!(path.exists());
    }

    #[test]
    fn a_stale_socket_is_removed_and_a_missing_one_is_fine() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.sock");
        clear_stale_socket(&path).expect("missing");
        drop(StdListener::bind(&path).expect("bind"));
        assert!(path.exists(), "dropping a listener leaves the file");
        clear_stale_socket(&path).expect("stale");
        assert!(!path.exists());
    }

    #[test]
    fn a_file_that_is_not_a_socket_is_never_removed() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("f");
        std::fs::write(&file, "x").expect("write");
        assert!(clear_stale_socket(&file).is_err());
        assert!(file.exists());
        assert!(clear_stale_socket(dir.path()).is_err());
        assert!(dir.path().exists());
    }
}
