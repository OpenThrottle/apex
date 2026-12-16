//! A SQLite cookie store read from a temporary copy, so a browser that is running (and holds its
//! store locked) is fine. The copy is removed when the read ends, on success and on error.

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;

use crate::{Error, Platform};

/// A copy of a store and a connection to it.
pub(crate) struct StoreCopy {
    dir: TempDir,
    pub(crate) conn: SqliteConnection,
}

/// Copy `store`, with its write-ahead log and journal when there are any, into a new folder in
/// `scratch`, and open the copy. Dropping the result removes the folder.
pub(crate) async fn open(
    scratch: &Path,
    store: &Path,
    platform: Platform,
) -> Result<StoreCopy, Error> {
    let dir = tempfile::Builder::new()
        .prefix("ot-cookie-import-")
        .tempdir_in(scratch)
        .map_err(|source| Error::io(scratch, source, platform))?;
    let copy = dir.path().join("cookies.sqlite");
    std::fs::copy(store, &copy).map_err(|source| Error::io(store, source, platform))?;
    for suffix in ["-wal", "-journal"] {
        let mut side = store.as_os_str().to_owned();
        side.push(suffix);
        let mut to = copy.as_os_str().to_owned();
        to.push(suffix);
        match std::fs::copy(&side, &to) {
            Ok(_) => {}
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(Error::io(Path::new(&side), source, platform)),
        }
    }
    let conn = SqliteConnectOptions::new()
        .filename(&copy)
        .create_if_missing(false)
        .connect()
        .await?;
    Ok(StoreCopy { dir, conn })
}

impl StoreCopy {
    /// Close the connection, then remove the copy.
    pub(crate) async fn close(self) {
        let Self { dir, conn } = self;
        // The copy goes either way; a failed close only leaves sqlx's handle to drop.
        let _ = conn.close().await;
        let _ = dir.close();
    }
}

/// Run `read` on a copy of `store`, removing the copy whatever it returns.
pub(crate) async fn with_copy<T, F>(
    scratch: &Path,
    store: &Path,
    platform: Platform,
    read: F,
) -> Result<T, Error>
where
    F: AsyncFnOnce(&mut SqliteConnection) -> Result<T, Error>,
{
    let mut copy = open(scratch, store, platform).await?;
    let result = read(&mut copy.conn).await;
    copy.close().await;
    result
}
