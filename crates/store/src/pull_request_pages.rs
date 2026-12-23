//! What the Pull requests page keeps (`pull_request_views`, `pull_request_draft_comments` and
//! `pull_request_viewed_files`, migration 0135, plan 01a2a1b0): saved views, review comments
//! drafted locally until they are submitted, and the files marked viewed.

use ot_api::domain::{
    DraftReviewComment, DraftReviewCommentId, NewDraftReviewComment, PullRequestFilter,
    PullRequestSort, PullRequestSortOrder, PullRequestViewId, RepositoryId, ReviewGuide,
    ReviewGuideStep, SavedPullRequestView, UnixMillis, ViewedFile,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Store, StoreError};

/// The longest name a view may have.
const VIEW_NAME_MAX: usize = 80;

fn text<T: Serialize>(value: T) -> Result<String, StoreError> {
    match serde_json::to_value(value).map_err(StoreError::corrupt)? {
        serde_json::Value::String(text) => Ok(text),
        other => Err(StoreError::corrupt(format!("not a string: {other}"))),
    }
}

fn parse<T: DeserializeOwned>(text: String) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(text)).map_err(StoreError::corrupt)
}

struct ViewRow {
    id: String,
    name: String,
    filter: String,
    sort: String,
    sort_order: String,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<ViewRow> for SavedPullRequestView {
    type Error = StoreError;

    fn try_from(row: ViewRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            filter: serde_json::from_str(&row.filter).map_err(StoreError::corrupt)?,
            sort: parse(row.sort)?,
            order: parse(row.sort_order)?,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

struct DraftRow {
    id: String,
    repository_id: String,
    number: i64,
    head_sha: String,
    path: String,
    line: i64,
    side: String,
    body: String,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<DraftRow> for DraftReviewComment {
    type Error = StoreError;

    fn try_from(row: DraftRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            number: u64::try_from(row.number).map_err(StoreError::corrupt)?,
            head_sha: row.head_sha,
            path: row.path,
            line: u32::try_from(row.line).map_err(StoreError::corrupt)?,
            side: parse(row.side)?,
            body: row.body,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

fn number_column(number: u64) -> Result<i64, StoreError> {
    i64::try_from(number).map_err(|_| StoreError::Invalid("pull request number too large".into()))
}

fn view_name(name: &str) -> Result<String, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > VIEW_NAME_MAX {
        return Err(StoreError::Invalid(format!(
            "a view's name is 1 to {VIEW_NAME_MAX} characters"
        )));
    }
    Ok(name.to_owned())
}

fn name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("a view named \"{name}\" already exists"))
        }
        _ => StoreError::Database(err),
    }
}

impl Store {
    /// The saved views, in the order the user put them (oldest first until they move one).
    pub async fn list_pull_request_views(&self) -> Result<Vec<SavedPullRequestView>, StoreError> {
        sqlx::query_as!(
            ViewRow,
            r#"SELECT id AS "id!", name AS "name!", filter AS "filter!", sort AS "sort!",
                      sort_order AS "sort_order!", created_at AS "created_at!",
                      updated_at AS "updated_at!"
               FROM pull_request_views ORDER BY position, created_at, id"#,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(SavedPullRequestView::try_from)
        .collect()
    }

    /// Save a view. With `id`, that view is replaced (`NotFound` when it is gone); without, a
    /// new one is made. `Invalid` for a bad name or one another view has (without regard to case).
    pub async fn save_pull_request_view(
        &self,
        id: Option<PullRequestViewId>,
        name: &str,
        filter: &PullRequestFilter,
        sort: PullRequestSort,
        order: PullRequestSortOrder,
    ) -> Result<SavedPullRequestView, StoreError> {
        let name = view_name(name)?;
        let filter_json = serde_json::to_string(filter).map_err(StoreError::corrupt)?;
        let (sort_text, order_text) = (text(sort)?, text(order)?);
        let now = UnixMillis::now().0;
        let view_id = match id {
            Some(id) => {
                let key = id.to_string();
                let done = sqlx::query!(
                    "UPDATE pull_request_views
                     SET name = ?2, filter = ?3, sort = ?4, sort_order = ?5, updated_at = ?6
                     WHERE id = ?1",
                    key,
                    name,
                    filter_json,
                    sort_text,
                    order_text,
                    now,
                )
                .execute(&self.pool)
                .await
                .map_err(|err| name_taken(err, &name))?;
                if done.rows_affected() == 0 {
                    return Err(StoreError::NotFound("pull request view"));
                }
                id
            }
            None => {
                let id = PullRequestViewId::new_v7();
                let key = id.to_string();
                sqlx::query!(
                    "INSERT INTO pull_request_views
                       (id, name, filter, sort, sort_order, created_at, updated_at, position)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6,
                             (SELECT coalesce(max(position) + 1, 0) FROM pull_request_views))",
                    key,
                    name,
                    filter_json,
                    sort_text,
                    order_text,
                    now,
                )
                .execute(&self.pool)
                .await
                .map_err(|err| name_taken(err, &name))?;
                id
            }
        };
        let key = view_id.to_string();
        sqlx::query_as!(
            ViewRow,
            r#"SELECT id AS "id!", name AS "name!", filter AS "filter!", sort AS "sort!",
                      sort_order AS "sort_order!", created_at AS "created_at!",
                      updated_at AS "updated_at!"
               FROM pull_request_views WHERE id = ?1"#,
            key,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("pull request view"))?
        .try_into()
    }

    /// Delete a view; `NotFound` when it is gone.
    pub async fn delete_pull_request_view(&self, id: PullRequestViewId) -> Result<(), StoreError> {
        let key = id.to_string();
        let done = sqlx::query!("DELETE FROM pull_request_views WHERE id = ?1", key)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("pull request view"));
        }
        Ok(())
    }

    /// Put the views in the order `ids` gives; a view `ids` leaves out follows them in its old
    /// order, an id with no view is ignored.
    pub async fn reorder_pull_request_views(
        &self,
        ids: &[PullRequestViewId],
    ) -> Result<(), StoreError> {
        let mut order: Vec<String> = Vec::new();
        for id in ids {
            let key = id.to_string();
            if !order.contains(&key) {
                order.push(key);
            }
        }
        for view in self.list_pull_request_views().await? {
            let key = view.id.to_string();
            if !order.contains(&key) {
                order.push(key);
            }
        }
        let mut tx = self.pool.begin().await?;
        for (position, key) in order.iter().enumerate() {
            let position = i64::try_from(position).map_err(StoreError::corrupt)?;
            sqlx::query!(
                "UPDATE pull_request_views SET position = ?2 WHERE id = ?1",
                key,
                position,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Add a draft review comment. `Invalid` for no text, no file or no line;
    /// `NotFound` when the repository is gone.
    pub async fn add_draft_review_comment(
        &self,
        new: NewDraftReviewComment,
    ) -> Result<DraftReviewComment, StoreError> {
        if new.body.trim().is_empty() || new.path.trim().is_empty() || new.line == 0 {
            return Err(StoreError::Invalid(
                "a line comment needs a file, a line and some text".into(),
            ));
        }
        let id = DraftReviewCommentId::new_v7();
        let (key, repository) = (id.to_string(), new.repository_id.to_string());
        let (number, line) = (number_column(new.number)?, i64::from(new.line));
        let side = text(new.side)?;
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO pull_request_draft_comments
               (id, repository_id, number, head_sha, path, line, side, body, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            key,
            repository,
            number,
            new.head_sha,
            new.path,
            line,
            side,
            new.body,
            now,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        Ok(DraftReviewComment {
            id,
            repository_id: new.repository_id,
            number: new.number,
            head_sha: new.head_sha,
            path: new.path,
            line: new.line,
            side: new.side,
            body: new.body,
            created_at: UnixMillis(now),
            updated_at: UnixMillis(now),
        })
    }

    /// Change a draft's text; `NotFound` when it is gone, `Invalid` for no text.
    pub async fn edit_draft_review_comment(
        &self,
        id: DraftReviewCommentId,
        body: &str,
    ) -> Result<(), StoreError> {
        if body.trim().is_empty() {
            return Err(StoreError::Invalid("a comment needs some text".into()));
        }
        let key = id.to_string();
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE pull_request_draft_comments SET body = ?2, updated_at = ?3 WHERE id = ?1",
            key,
            body,
            now,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("draft review comment"));
        }
        Ok(())
    }

    /// Delete a draft; `NotFound` when it is gone.
    pub async fn delete_draft_review_comment(
        &self,
        id: DraftReviewCommentId,
    ) -> Result<(), StoreError> {
        let key = id.to_string();
        let done = sqlx::query!("DELETE FROM pull_request_draft_comments WHERE id = ?1", key)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("draft review comment"));
        }
        Ok(())
    }

    /// A pull request's drafts, oldest first, whatever head commit they were written at.
    pub async fn list_draft_review_comments(
        &self,
        repository: RepositoryId,
        number: u64,
    ) -> Result<Vec<DraftReviewComment>, StoreError> {
        let (repository, number) = (repository.to_string(), number_column(number)?);
        sqlx::query_as!(
            DraftRow,
            r#"SELECT id AS "id!", repository_id AS "repository_id!", number AS "number!",
                      head_sha AS "head_sha!", path AS "path!", line AS "line!", side AS "side!",
                      body AS "body!", created_at AS "created_at!", updated_at AS "updated_at!"
               FROM pull_request_draft_comments
               WHERE repository_id = ?1 AND number = ?2
               ORDER BY created_at, id"#,
            repository,
            number,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(DraftReviewComment::try_from)
        .collect()
    }

    /// Delete a pull request's drafts, once its review is submitted; how many went.
    pub async fn clear_draft_review_comments(
        &self,
        repository: RepositoryId,
        number: u64,
    ) -> Result<u64, StoreError> {
        let (repository, number) = (repository.to_string(), number_column(number)?);
        let done = sqlx::query!(
            "DELETE FROM pull_request_draft_comments WHERE repository_id = ?1 AND number = ?2",
            repository,
            number,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Mark `path` viewed at `hash`; marking again keeps one row with the new hash.
    pub async fn mark_pull_request_file_viewed(
        &self,
        repository: RepositoryId,
        number: u64,
        path: &str,
        hash: &str,
    ) -> Result<ViewedFile, StoreError> {
        if path.trim().is_empty() || hash.trim().is_empty() {
            return Err(StoreError::Invalid(
                "a viewed mark needs a file and a hash".into(),
            ));
        }
        let (key, n) = (repository.to_string(), number_column(number)?);
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO pull_request_viewed_files (repository_id, number, path, hash, marked_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (repository_id, number, path)
             DO UPDATE SET hash = excluded.hash, marked_at = excluded.marked_at",
            key,
            n,
            path,
            hash,
            now,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        Ok(ViewedFile {
            repository_id: repository,
            number,
            path: path.to_owned(),
            hash: hash.to_owned(),
            marked_at: UnixMillis(now),
        })
    }

    /// Take the viewed mark off `path`; true when there was one.
    pub async fn unmark_pull_request_file_viewed(
        &self,
        repository: RepositoryId,
        number: u64,
        path: &str,
    ) -> Result<bool, StoreError> {
        let (key, n) = (repository.to_string(), number_column(number)?);
        let done = sqlx::query!(
            "DELETE FROM pull_request_viewed_files
             WHERE repository_id = ?1 AND number = ?2 AND path = ?3",
            key,
            n,
            path,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// A pull request's viewed marks, by path.
    pub async fn list_pull_request_viewed_files(
        &self,
        repository: RepositoryId,
        number: u64,
    ) -> Result<Vec<ViewedFile>, StoreError> {
        let (key, n) = (repository.to_string(), number_column(number)?);
        let rows = sqlx::query!(
            r#"SELECT path AS "path!", hash AS "hash!", marked_at AS "marked_at!"
               FROM pull_request_viewed_files
               WHERE repository_id = ?1 AND number = ?2 ORDER BY path"#,
            key,
            n,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ViewedFile {
                repository_id: repository,
                number,
                path: row.path,
                hash: row.hash,
                marked_at: UnixMillis(row.marked_at),
            })
            .collect())
    }
    /// Keep `guide`, replacing the one already kept for the same pull request and head commit.
    pub async fn save_pull_request_review_guide(
        &self,
        guide: &ReviewGuide,
    ) -> Result<(), StoreError> {
        let (key, n) = (
            guide.repository_id.to_string(),
            number_column(guide.number)?,
        );
        let steps = serde_json::to_string(&guide.steps).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "INSERT INTO pull_request_review_guides
                 (repository_id, number, head_sha, generator, summary, steps, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (repository_id, number, head_sha)
             DO UPDATE SET generator = excluded.generator, summary = excluded.summary,
                           steps = excluded.steps, created_at = excluded.created_at",
            key,
            n,
            guide.head_sha,
            guide.generator,
            guide.summary,
            steps,
            guide.created_at.0,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        Ok(())
    }

    /// The newest guide kept for a pull request, whatever commit it was written for.
    pub async fn latest_pull_request_review_guide(
        &self,
        repository: RepositoryId,
        number: u64,
    ) -> Result<Option<ReviewGuide>, StoreError> {
        let (key, n) = (repository.to_string(), number_column(number)?);
        let row = sqlx::query!(
            r#"SELECT head_sha AS "head_sha!", generator AS "generator!", summary AS "summary!",
                      steps AS "steps!", created_at AS "created_at!"
               FROM pull_request_review_guides
               WHERE repository_id = ?1 AND number = ?2
               ORDER BY created_at DESC LIMIT 1"#,
            key,
            n,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let steps: Vec<ReviewGuideStep> =
                serde_json::from_str(&row.steps).map_err(StoreError::corrupt)?;
            Ok(ReviewGuide {
                repository_id: repository,
                number,
                head_sha: row.head_sha,
                generator: row.generator,
                summary: row.summary,
                steps,
                created_at: UnixMillis(row.created_at),
            })
        })
        .transpose()
    }
}
