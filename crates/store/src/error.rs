//! Store errors.

use std::path::PathBuf;

/// What a store call can fail with.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0} not found")]
    NotFound(&'static str),
    /// The request is well formed but not allowed in the current state: a rule refused it.
    #[error("{0}")]
    Invalid(String),
    #[error("could not create {0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A stored value the domain types reject: a bad id or status. A bug or a hand edit.
    #[error("corrupt row: {0}")]
    Corrupt(String),
}

impl StoreError {
    pub(crate) fn corrupt(err: impl std::fmt::Display) -> Self {
        Self::Corrupt(err.to_string())
    }

    /// Map a foreign-key failure to "not found" for the referenced row.
    pub(crate) fn or_missing(err: sqlx::Error, what: &'static str) -> Self {
        match &err {
            sqlx::Error::Database(db) if db.is_foreign_key_violation() => Self::NotFound(what),
            _ => Self::Database(err),
        }
    }
}
