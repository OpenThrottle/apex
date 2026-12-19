//! Opening the SQLite file.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::StoreError;

/// Every migration, embedded at compile time.
static MIGRATOR: Migrator = sqlx::migrate!("../../databases/openthrottle/migrations");

/// Open `path` in WAL mode with foreign keys on, creating it and its parent folder if needed, and
/// run every pending migration, then the rewrites that need Rust (saved allowed commands).
pub async fn open_pool(path: &Path) -> Result<SqlitePool, StoreError> {
    register_sqlite_vec();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| StoreError::Io(parent.to_owned(), err))?;
    }
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        // NORMAL is durable in WAL mode except for the last commits before a power loss.
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;
    MIGRATOR.run(&pool).await?;
    crate::schedules::migrate_allowed_commands(&pool).await?;
    Ok(pool)
}

/// Load sqlite-vec into every SQLite connection this process opens from now on. It is compiled in
/// (the `sqlite-vec` crate builds its C source), so there is no extension file to ship or find.
#[allow(unsafe_code)]
fn register_sqlite_vec() {
    use std::ffi::{c_char, c_int};

    use libsqlite3_sys::{sqlite3, sqlite3_api_routines, sqlite3_auto_extension};

    type EntryPoint =
        unsafe extern "C" fn(*mut sqlite3, *mut *mut c_char, *const sqlite3_api_routines) -> c_int;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is a standard SQLite extension entry point, so it has the
        // `EntryPoint` signature; the crate merely declares it as `fn()`. It is linked into this
        // binary and lives for the whole process, which `sqlite3_auto_extension` requires.
        unsafe {
            let entry = std::mem::transmute::<*const (), EntryPoint>(
                sqlite_vec::sqlite3_vec_init as *const (),
            );
            sqlite3_auto_extension(Some(entry));
        }
    });
}
