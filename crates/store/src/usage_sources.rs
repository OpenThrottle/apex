//! The HTTP quota sources (plan 01a2d21c): `usage_sources`, each with the last good answer it gave.
//! The tokens are in the secret store; who may be asked, and when, is `ot-service`'s to decide.

use ot_api::domain::{SourceAccount, UnixMillis, UsageSource, UsageSourceId};

use crate::{Store, StoreError};

/// A source and what it last answered.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageSourceRow {
    pub source: UsageSource,
    /// Where its token is in the secret store.
    pub token_ref: Option<String>,
    /// Which edit of it this is; what it answers is kept only while that is still so.
    pub revision: i64,
    /// When it was last asked, whether or not it answered.
    pub asked_at: Option<UnixMillis>,
    /// Why the last try failed.
    pub failure: Option<String>,
    /// When `accounts` were read.
    pub read_at: Option<UnixMillis>,
    pub accounts: Vec<SourceAccount>,
}

impl Store {
    /// Every source, the one added first first.
    pub async fn usage_sources(&self) -> Result<Vec<UsageSourceRow>, StoreError> {
        let rows = sqlx::query!(
            "SELECT id, label, url, token_ref, token_hint, revision, asked_at, failure, read_at,
                 accounts
             FROM usage_sources ORDER BY created_at, id"
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(UsageSourceRow {
                    source: UsageSource {
                        id: row.id.parse().map_err(StoreError::corrupt)?,
                        label: row.label,
                        url: row.url,
                        token_hint: row.token_hint,
                    },
                    token_ref: row.token_ref,
                    revision: row.revision,
                    asked_at: row.asked_at.map(UnixMillis),
                    failure: row.failure,
                    read_at: row.read_at.map(UnixMillis),
                    accounts: row
                        .accounts
                        .map(|accounts| serde_json::from_str(&accounts))
                        .transpose()
                        .map_err(StoreError::corrupt)?
                        .unwrap_or_default(),
                })
            })
            .collect()
    }

    pub async fn usage_source(
        &self,
        id: UsageSourceId,
    ) -> Result<Option<UsageSourceRow>, StoreError> {
        let sources = self.usage_sources().await?;
        Ok(sources.into_iter().find(|row| row.source.id == id))
    }

    pub async fn add_usage_source(
        &self,
        source: &UsageSource,
        token_ref: Option<&str>,
    ) -> Result<(), StoreError> {
        let id = source.id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO usage_sources (id, label, url, token_ref, token_hint, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            id,
            source.label,
            source.url,
            token_ref,
            source.token_hint,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Change a source that is still at `revision`; false when it is not, or is gone. A new URL
    /// forgets what the old one answered, and with a new URL or token it may be asked at once.
    pub async fn edit_usage_source(
        &self,
        source: &UsageSource,
        token_ref: Option<&str>,
        revision: i64,
    ) -> Result<bool, StoreError> {
        let id = source.id.to_string();
        let edited = sqlx::query!(
            "UPDATE usage_sources SET label = ?2, url = ?3, token_ref = ?4, token_hint = ?5,
                 revision = revision + 1,
                 asked_at = CASE WHEN url = ?3 AND token_ref IS ?4 THEN asked_at END,
                 failure = CASE WHEN url = ?3 AND token_ref IS ?4 THEN failure END,
                 read_at = CASE WHEN url = ?3 THEN read_at END,
                 accounts = CASE WHEN url = ?3 THEN accounts END
             WHERE id = ?1 AND revision = ?6",
            id,
            source.label,
            source.url,
            token_ref,
            source.token_hint,
            revision,
        )
        .execute(&self.pool)
        .await?;
        Ok(edited.rows_affected() > 0)
    }

    /// Forget a source and what it answered. False when there was none.
    pub async fn remove_usage_source(&self, id: UsageSourceId) -> Result<bool, StoreError> {
        let id = id.to_string();
        let removed = sqlx::query!("DELETE FROM usage_sources WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        Ok(removed.rows_affected() > 0)
    }

    /// Keep a good answer, taken `at`, in place of the one before it. Nothing when the source was
    /// edited or removed since `revision`.
    pub async fn record_usage_source(
        &self,
        id: UsageSourceId,
        revision: i64,
        accounts: &[SourceAccount],
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let accounts = serde_json::to_string(accounts).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "UPDATE usage_sources SET asked_at = ?3, failure = NULL, read_at = ?3, accounts = ?4
             WHERE id = ?1 AND revision = ?2",
            id,
            revision,
            at.0,
            accounts,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record that asking failed `at`, and why. The last good answer stays as it was.
    pub async fn record_usage_source_failure(
        &self,
        id: UsageSourceId,
        revision: i64,
        message: &str,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        sqlx::query!(
            "UPDATE usage_sources SET asked_at = ?3, failure = ?4 WHERE id = ?1 AND revision = ?2",
            id,
            revision,
            at.0,
            message,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
