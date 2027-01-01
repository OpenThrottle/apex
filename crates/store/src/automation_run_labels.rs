//! What a command run's script says of it (plan a499dbeb, A15 and A16): its subject and its tags. A run
//! begins with its automation's fixed tags and the item that started it (`insert_run_in`).

use ot_api::domain::{AutomationRun, AutomationRunId, RunSubject, UnixMillis};
use ot_automation::check_tags;
use sqlx::SqliteConnection;

use crate::automation_runs::{changed_in, get_run_in};
use crate::{Store, StoreError};

/// The run, if it is a command's that is still open.
async fn open_command_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<AutomationRun, StoreError> {
    let run = get_run_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("automation run"))?;
    if run.command.is_none() {
        return Err(StoreError::Invalid(
            "only a command's run gets a subject and tags from its script".to_owned(),
        ));
    }
    if !run.status.is_open() {
        return Err(StoreError::Invalid(format!("run {id} is not running")));
    }
    Ok(run)
}

impl Store {
    /// Say what an open command run is about, in place of what it was about.
    ///
    /// # Errors
    /// `NotFound` for an unknown run; `Invalid` for a prompt's, and one that has ended.
    pub async fn set_command_subject(
        &self,
        run_id: AutomationRunId,
        subject: &RunSubject,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let run = open_command_in(&mut tx, &id).await?;
        if run.subject.as_ref() == Some(subject) {
            return Ok(run);
        }
        let json = serde_json::to_string(subject).map_err(StoreError::corrupt)?;
        let reference = subject.reference();
        sqlx::query!(
            "UPDATE automation_runs SET subject = ?2, subject_ref = ?3 WHERE id = ?1",
            id,
            json,
            reference,
        )
        .execute(&mut *tx)
        .await?;
        self.relabelled(tx, &id, run, now).await
    }

    /// Add `tags` to an open command run, or take them off it. One it has already, or has not, is no
    /// error; one too many is, and then none is added.
    ///
    /// # Errors
    /// As [`Store::set_command_subject`]; `Invalid` for a tag that may not be one, and past
    /// [`ot_api::domain::MAX_RUN_TAGS`].
    pub async fn tag_command_run(
        &self,
        run_id: AutomationRunId,
        tags: &[String],
        remove: bool,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let run = open_command_in(&mut tx, &id).await?;
        let mut wanted = run.tags.clone();
        if remove {
            wanted.retain(|tag| !tags.contains(tag));
        } else {
            for tag in tags {
                if !wanted.contains(tag) {
                    wanted.push(tag.clone());
                }
            }
            check_tags(&wanted)?;
        }
        if wanted == run.tags {
            return Ok(run);
        }
        for tag in run.tags.iter().filter(|tag| !wanted.contains(tag)) {
            sqlx::query!(
                "DELETE FROM automation_run_tags WHERE run_id = ?1 AND tag = ?2",
                id,
                tag,
            )
            .execute(&mut *tx)
            .await?;
        }
        for tag in wanted.iter().filter(|tag| !run.tags.contains(tag)) {
            sqlx::query!(
                "INSERT INTO automation_run_tags (run_id, tag) VALUES (?1, ?2)",
                id,
                tag,
            )
            .execute(&mut *tx)
            .await?;
        }
        self.relabelled(tx, &id, run, now).await
    }

    /// Commit a change to what `run` is found by, and return it as it is now.
    async fn relabelled(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        id: &str,
        run: AutomationRun,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let change = changed_in(&mut tx, Some(run.automation_id.to_string()), now).await?;
        let run = get_run_in(&mut tx, id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))?;
        tx.commit().await?;
        self.publish_changes(change);
        Ok(run)
    }

    /// Every tag a run has, each once, in alphabetical order.
    pub async fn automation_run_tags(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT tag AS "tag!" FROM automation_run_tags
               GROUP BY tag ORDER BY tag COLLATE NOCASE, tag"#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
