//! Reading another CLI's SQLite store, read-only (plan 01a29b70's follow-up).
//!
//! Goose and Hermes keep a subagent's steps in the SQLite file they run on. A driver only reads
//! it, so the file is opened with `SQLITE_OPEN_READONLY` (never created, never written, no
//! journal mode set) and the reader is a sync call for [`crate::subagents::ChildSource`]: a
//! thread of its own runs one query on a small runtime, so it is safe inside the daemon's.

use std::path::Path;

use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, Row};

/// One row, each column read as text (`CAST` a number in the query).
pub(crate) type TextRow = Vec<Option<String>>;

/// Whether `id` can be bound as a session id: what the CLIs mint (letters, digits, `-`, `_`).
/// Every id is checked with this before it reaches a query or a path.
pub(crate) fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Run `sql` (always a literal, so never built from an id) with `binds` against the database at `path`, opened read-only. `None` when the
/// file is missing, locked, or does not have the tables: the caller shows nothing then.
pub(crate) fn query(path: &Path, sql: &'static str, binds: &[&str]) -> Option<Vec<TextRow>> {
    if !path.is_file() {
        return None;
    }
    let path = path.to_owned();
    let binds: Vec<String> = binds.iter().map(|b| (*b).to_owned()).collect();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        runtime.block_on(async move {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .read_only(true)
                .create_if_missing(false);
            let mut conn = sqlx::SqliteConnection::connect_with(&options).await.ok()?;
            let mut query = sqlx::query(sql);
            for bind in &binds {
                query = query.bind(bind);
            }
            let rows = query.fetch_all(&mut conn).await.ok()?;
            let _ = conn.close().await;
            Some(
                rows.iter()
                    .map(|row| {
                        (0..row.len())
                            .map(|i| row.try_get::<Option<String>, _>(i).ok().flatten())
                            .collect()
                    })
                    .collect(),
            )
        })
    })
    .join()
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_cannot_leave_a_path_or_a_query() {
        assert!(is_id("20261224_2"));
        assert!(is_id("local-9c9e"));
        for bad in ["", "../x", "a b", "a'b", "a;b", "a/b", "é"] {
            assert!(!is_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_missing_file_is_not_created_or_read() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("none.db");
        assert_eq!(query(&path, "select 1", &[]), None);
        assert!(!path.exists());
    }

    #[test]
    fn a_database_is_read_but_never_written() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("a.db");
        let out = std::process::Command::new("sqlite3")
            .arg(&path)
            .arg("create table t(a text, n integer); insert into t values ('x', 4);")
            .status();
        if !out.is_ok_and(|s| s.success()) {
            return; // no sqlite3 binary here
        }
        let rows = query(
            &path,
            "select a, cast(n as text) from t where a = ?",
            &["x"],
        );
        assert_eq!(
            rows,
            Some(vec![vec![Some("x".to_owned()), Some("4".to_owned())]])
        );
        assert_eq!(query(&path, "delete from t", &[]), None, "read-only");
        assert_eq!(
            query(&path, "select cast(count(*) as text) from t", &[]),
            Some(vec![vec![Some("1".to_owned())]]),
            "the row is still there"
        );
    }
}
