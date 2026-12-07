//! Issues linked to a plan (`plan_issue_links`, migration 0068): a copy of what the plan draws for
//! each issue. The reverse read, a plan in an issue's linked work, is in `linked_work`.

use ot_api::domain::{IssueSummary, PlanId, PlanIssueLink, RepositoryId, UnixMillis};

use crate::{Store, StoreError};

struct LinkRow {
    repository_id: String,
    issue_key: String,
    display_key: String,
    title: String,
    url: String,
    tracker: String,
    linked_at: i64,
}

impl TryFrom<LinkRow> for PlanIssueLink {
    type Error = StoreError;

    fn try_from(row: LinkRow) -> Result<Self, StoreError> {
        Ok(Self {
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            key: row.issue_key,
            display_key: row.display_key,
            title: row.title,
            url: row.url,
            tracker: row.tracker.parse().map_err(StoreError::corrupt)?,
            linked_at: UnixMillis(row.linked_at),
        })
    }
}

impl Store {
    /// Link `issue`, read from `repository_id`'s tracker, to a plan. Linking it again refreshes
    /// the copy (key, title, url) and keeps when it was first linked. Returns the plan's links.
    pub async fn link_plan_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        issue: &IssueSummary,
    ) -> Result<Vec<PlanIssueLink>, StoreError> {
        let (plan, repository) = (plan_id.to_string(), repository_id.to_string());
        let display_key = issue.display_key();
        let tracker = issue.tracker.as_str();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO plan_issue_links
                 (plan_id, repository_id, issue_key, display_key, title, url, tracker, linked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (plan_id, repository_id, issue_key) DO UPDATE SET
                 display_key = excluded.display_key, title = excluded.title,
                 url = excluded.url, tracker = excluded.tracker",
            plan,
            repository,
            issue.key,
            display_key,
            issue.title,
            issue.url,
            tracker,
            now,
        )
        .execute(&self.pool)
        .await?;
        self.plan_issue_links(plan_id).await
    }

    /// Unlink an issue from a plan (a no-op when it is not linked). Returns the plan's links.
    pub async fn unlink_plan_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: &str,
    ) -> Result<Vec<PlanIssueLink>, StoreError> {
        let (plan, repository) = (plan_id.to_string(), repository_id.to_string());
        sqlx::query!(
            "DELETE FROM plan_issue_links
             WHERE plan_id = ?1 AND repository_id = ?2 AND issue_key = ?3",
            plan,
            repository,
            key,
        )
        .execute(&self.pool)
        .await?;
        self.plan_issue_links(plan_id).await
    }

    /// A plan's linked issues, in the order they were linked.
    pub async fn plan_issue_links(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<PlanIssueLink>, StoreError> {
        let plan = plan_id.to_string();
        sqlx::query_as!(
            LinkRow,
            r#"SELECT repository_id AS "repository_id!", issue_key AS "issue_key!",
                      display_key AS "display_key!", title AS "title!", url AS "url!",
                      tracker AS "tracker!", linked_at AS "linked_at!"
               FROM plan_issue_links WHERE plan_id = ?1
               ORDER BY linked_at, repository_id, issue_key"#,
            plan,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(PlanIssueLink::try_from)
        .collect()
    }
}
