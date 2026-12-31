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

/// Names an already migrated database file that a debug build copies when it creates a new one, so a
/// test does not replay every migration (0.5 s of CPU and over 1 s of wall time for each `otd` a
/// test starts, measured with 154 migrations). `cargo xtask test-db` makes the file and names it
/// for nextest's tests. Release builds never read it.
#[cfg(debug_assertions)]
const TEMPLATE_VAR: &str = "OT_TEST_DB_TEMPLATE";

/// Open `path` in WAL mode with foreign keys on, creating it and its parent folder if needed, and
/// run every pending migration, then the rewrites that need Rust (saved allowed commands).
pub async fn open_pool(path: &Path) -> Result<SqlitePool, StoreError> {
    register_sqlite_vec();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| StoreError::Io(parent.to_owned(), err))?;
    }
    #[cfg(debug_assertions)]
    let from_template = std::env::var_os(TEMPLATE_VAR)
        .is_some_and(|template| copy_template(Path::new(&template), path));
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
    // Also after a copied template: it checks every applied migration's checksum against the ones
    // compiled in, and runs any the template lacks, so a stale template fails or catches up.
    MIGRATOR.run(&pool).await?;
    #[cfg(debug_assertions)]
    if from_template {
        renew_random_ids(&pool).await?;
    }
    crate::automations::migrate_allowed_commands(&pool).await?;
    Ok(pool)
}

/// Create `path` as a copy of `template`, and say whether it did. It never touches a file that is
/// there, and any failure only means the migrations run from the first one, as without a template.
#[cfg(debug_assertions)]
fn copy_template(template: &Path, path: &Path) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COPIES: AtomicU64 = AtomicU64::new(0);

    if path.exists() {
        return false;
    }
    // Whole before it has its name, and `hard_link` refuses a name that is taken: a second opener
    // of the same new path sees no file or all of it.
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(
        ".template-{}-{}",
        std::process::id(),
        COPIES.fetch_add(1, Ordering::Relaxed)
    ));
    let partial = Path::new(&partial);
    let copied = std::fs::copy(template, partial)
        .and_then(|_| std::fs::hard_link(partial, path))
        .is_ok();
    let _ = std::fs::remove_file(partial);
    copied
}

/// Migration 0101 gives each new database's Default browser profile a random id. Every copy of one
/// template would share it, so a copy gets its own.
#[cfg(debug_assertions)]
async fn renew_random_ids(pool: &SqlitePool) -> Result<(), StoreError> {
    // A runtime query: test support, not part of the checked statements.
    sqlx::query(
        "UPDATE browser_profiles SET id = lower(hex(randomblob(4)) || '-' || hex(randomblob(2))
             || '-4' || substr(hex(randomblob(2)), 2)
             || '-' || substr('89ab', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2)
             || '-' || hex(randomblob(6)))",
    )
    .execute(pool)
    .await?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Every table, index and trigger, and every applied migration.
    async fn shape(pool: &SqlitePool) -> anyhow::Result<(Vec<String>, Vec<Vec<u8>>)> {
        Ok((
            sqlx::query_scalar(
                "SELECT type || name || ifnull(sql, '') FROM sqlite_schema ORDER BY 1",
            )
            .fetch_all(pool)
            .await?,
            sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations ORDER BY version")
                .fetch_all(pool)
                .await?,
        ))
    }

    async fn profile(pool: &SqlitePool) -> anyhow::Result<String> {
        Ok(sqlx::query_scalar("SELECT id FROM browser_profiles")
            .fetch_one(pool)
            .await?)
    }

    /// A database migrated from nothing whatever the environment says, closed into one file.
    async fn migrated(path: &Path) -> anyhow::Result<()> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await?;
        MIGRATOR.run(&pool).await?;
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_copied_template_opens_as_a_database_migrated_from_nothing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let template = dir.path().join("template.db");
        migrated(&template).await?;
        let (a, b) = (dir.path().join("a.db"), dir.path().join("b.db"));
        assert!(copy_template(&template, &a) && copy_template(&template, &b));
        let (a, b, plain) = (
            open_pool(&a).await?,
            open_pool(&b).await?,
            SqlitePool::connect_with(SqliteConnectOptions::new().filename(&template)).await?,
        );
        assert_eq!(shape(&a).await?, shape(&plain).await?);
        renew_random_ids(&a).await?;
        renew_random_ids(&b).await?;
        let ids = [
            profile(&a).await?,
            profile(&b).await?,
            profile(&plain).await?,
        ];
        assert!(ids[0] != ids[1] && ids[0] != ids[2] && ids[1] != ids[2]);
        assert_eq!(ids[0].len(), 36);
        Ok(())
    }

    #[test]
    fn a_template_never_replaces_a_file_and_a_missing_one_leaves_nothing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let template = dir.path().join("template.db");
        std::fs::write(&template, "template")?;
        let mine = dir.path().join("mine.db");
        std::fs::write(&mine, "mine")?;
        assert!(!copy_template(&template, &mine));
        assert_eq!(std::fs::read_to_string(&mine)?, "mine");
        let new = dir.path().join("new.db");
        assert!(!copy_template(&dir.path().join("gone.db"), &new));
        assert!(!new.exists());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }
}
