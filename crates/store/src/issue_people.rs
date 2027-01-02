//! The people a repository's issues can be assigned to, as its tracker last listed them: what the issue pickers
//! show at once after a restart.

use ot_api::domain::{IssueUser, RepositoryId, UnixMillis};

use crate::{Store, StoreError};

/// One kept listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuePeople {
    /// Which tracker, team and project the people are of.
    pub tracker: String,
    pub people: Vec<IssueUser>,
    pub read_at: UnixMillis,
}

impl Store {
    /// The people kept for the repository, `None` when none are.
    pub async fn issue_people(&self, id: RepositoryId) -> Result<Option<IssuePeople>, StoreError> {
        let id = id.to_string();
        sqlx::query!(
            "SELECT tracker, people, read_at FROM issue_people WHERE repository_id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| {
            Ok(IssuePeople {
                tracker: row.tracker,
                people: serde_json::from_str(&row.people).map_err(StoreError::corrupt)?,
                read_at: UnixMillis(row.read_at),
            })
        })
        .transpose()
    }

    /// Keep `listing` in place of what was kept for the repository.
    pub async fn keep_issue_people(
        &self,
        id: RepositoryId,
        listing: &IssuePeople,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let people = serde_json::to_string(&listing.people).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "INSERT OR REPLACE INTO issue_people (repository_id, tracker, people, read_at)
             VALUES (?1, ?2, ?3, ?4)",
            id,
            listing.tracker,
            people,
            listing.read_at.0,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forget the people kept for the repository, or for every repository.
    pub async fn forget_issue_people(&self, id: Option<RepositoryId>) -> Result<(), StoreError> {
        let id = id.map(|id| id.to_string());
        sqlx::query!(
            "DELETE FROM issue_people WHERE ?1 IS NULL OR repository_id = ?1",
            id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
