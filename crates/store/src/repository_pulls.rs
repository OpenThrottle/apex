//! What the last pull of each repository's primary checkout did (OT plan 01a2bf4f, decision 15).

use ot_api::domain::{RepositoryId, UnixMillis};
use ot_api::{Change, PullOutcome, PullResult};

use crate::events::record_change;
use crate::{Store, StoreError};

/// A repository's last pull, and how long its failures keep automatic ones away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryPull {
    pub result: PullResult,
    /// Failures in a row.
    pub failures: u32,
    pub retry_at: Option<UnixMillis>,
}

impl Store {
    /// The repository's last pull, `None` before the first.
    pub async fn repository_pull(
        &self,
        id: RepositoryId,
    ) -> Result<Option<RepositoryPull>, StoreError> {
        let id = id.to_string();
        sqlx::query!(
            "SELECT outcome, commits, reason, at, failures, retry_at
             FROM repository_pulls WHERE repository_id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| {
            let outcome = PullOutcome::ALL
                .into_iter()
                .find(|outcome| outcome.as_str() == row.outcome)
                .ok_or_else(|| StoreError::corrupt(format!("pull outcome {:?}", row.outcome)))?;
            Ok(RepositoryPull {
                result: PullResult {
                    outcome,
                    commits: u32::try_from(row.commits).map_err(StoreError::corrupt)?,
                    reason: row.reason,
                    at: UnixMillis(row.at),
                },
                failures: u32::try_from(row.failures).map_err(StoreError::corrupt)?,
                retry_at: row.retry_at.map(UnixMillis),
            })
        })
        .transpose()
    }

    /// Replace the repository's last pull. `announce` tells every client the repository changed;
    /// leave it out for one that says what the last one said.
    pub async fn record_repository_pull(
        &self,
        id: RepositoryId,
        pull: &RepositoryPull,
        announce: bool,
    ) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let result = &pull.result;
        let outcome = result.outcome.as_str();
        let retry_at = pull.retry_at.map(|at| at.0);
        let mut tx = self.begin().await?;
        let known = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            id_text,
        )
        .fetch_one(&mut *tx)
        .await?;
        if known == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        sqlx::query!(
            "INSERT OR REPLACE INTO repository_pulls
                 (repository_id, outcome, commits, reason, at, failures, retry_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            id_text,
            outcome,
            result.commits,
            result.reason,
            result.at.0,
            pull.failures,
            retry_at,
        )
        .execute(&mut *tx)
        .await?;
        let event = if announce {
            Some(record_change(&mut tx, Change::RepositoryChanged(id), result.at).await?)
        } else {
            None
        };
        tx.commit().await?;
        self.publish_changes(event);
        Ok(())
    }
}
